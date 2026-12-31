use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use snapshelf_protocol::{
    clamp_shelf_limit, is_valid_item_id, CaptureItem, LocalFileState, RemoteImageStatus,
    RemoteItemDto, SyncState,
};

/// 前端渲染所需的相架条目视图
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfItemView {
    pub id: String,
    pub created_at: i64,
    pub width: u32,
    pub height: u32,
    pub device_id: String,
    pub remote_status: RemoteImageStatus,
    pub image_ready: bool,
    pub sync_state: SyncState,
    pub thumb_path: String,
    pub image_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct IndexFile {
    items: Vec<CaptureItem>,
    deleted_ids: Vec<String>,
}

/// 按账号/本地模式隔离的环形截图缓存：
/// - 所有文件路径严格校验 UUIDv7 格式，杜绝路径穿越；
/// - 本地文件状态（LocalFileState）与远端同步状态（SyncState）彻底解耦；
/// - 损坏索引自动备份而非静默清空；移除 expect() 避免时钟回拨导致进程崩溃。
pub struct LocalShelfCache {
    root_dir: PathBuf,
    limit: usize,
    items: Vec<CaptureItem>,
    deleted_ids: Vec<String>,
}

impl LocalShelfCache {
    pub fn open(root_dir: PathBuf, limit: usize) -> std::io::Result<Self> {
        fs::create_dir_all(root_dir.join("images"))?;
        fs::create_dir_all(root_dir.join("thumbs"))?;

        let index_path = root_dir.join("index.json");
        let parsed = match fs::read_to_string(&index_path) {
            Ok(raw) => match serde_json::from_str::<IndexFile>(&raw) {
                Ok(idx) => idx,
                Err(_) => {
                    // 保留损坏索引备份，避免无声覆盖丢失排查依据
                    let backup = root_dir.join(format!(
                        "index.corrupted.{}.json",
                        chrono::Utc::now().timestamp()
                    ));
                    let _ = fs::copy(&index_path, backup);
                    IndexFile::default()
                }
            },
            Err(_) => IndexFile::default(),
        };

        let valid_items = parsed
            .items
            .into_iter()
            .filter(|it| is_valid_item_id(&it.id))
            .collect();
        let valid_deleted = parsed
            .deleted_ids
            .into_iter()
            .filter(|id| is_valid_item_id(id))
            .collect();

        let mut cache = Self {
            root_dir,
            limit: clamp_shelf_limit(limit),
            items: valid_items,
            deleted_ids: valid_deleted,
        };
        cache.sort_and_trim();
        cache.cleanup_orphan_files();
        let _ = cache.persist();
        Ok(cache)
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn image_path(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_item_id(id) {
            return Err(format!("invalid item id: {id}"));
        }
        Ok(self.root_dir.join("images").join(format!("{id}.png")))
    }

    pub fn thumb_path(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_item_id(id) {
            return Err(format!("invalid item id: {id}"));
        }
        Ok(self.root_dir.join("thumbs").join(format!("{id}.webp")))
    }

    pub fn drag_icon_path(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_item_id(id) {
            return Err(format!("invalid item id: {id}"));
        }
        Ok(self.root_dir.join("thumbs").join(format!("{id}.drag.png")))
    }

    pub fn set_limit(&mut self, limit: usize) -> Vec<String> {
        self.limit = clamp_shelf_limit(limit);
        let evicted = self.sort_and_trim();
        let _ = self.persist();
        evicted
    }

    pub fn list_views(&self) -> Vec<ShelfItemView> {
        self.items
            .iter()
            .filter(|it| it.sync_state != SyncState::PendingDelete)
            .map(|it| self.to_view(it))
            .collect()
    }

    pub fn list_raw(&self) -> &[CaptureItem] {
        &self.items
    }

    pub fn pending_delete_ids(&self) -> &[String] {
        &self.deleted_ids
    }

    pub fn clear_pending_delete(&mut self, id: &str) {
        self.deleted_ids.retain(|x| x != id);
        let _ = self.persist();
    }

    pub fn get(&self, id: &str) -> Option<&CaptureItem> {
        if !is_valid_item_id(id) {
            return None;
        }
        self.items.iter().find(|it| it.id == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// 插入本地新截图（不 panic：若时钟回拨导致被立即裁剪则返回明确错误）
    pub fn insert_local_item(
        &mut self,
        item: CaptureItem,
    ) -> Result<(ShelfItemView, Vec<String>), String> {
        if !is_valid_item_id(&item.id) {
            return Err("invalid item id".into());
        }
        let id = item.id.clone();
        self.items.retain(|existing| existing.id != id);
        self.items.push(item);
        let evicted = self.sort_and_trim();
        self.persist().map_err(|e| format!("persist index failed: {e}"))?;

        let view = self
            .items
            .iter()
            .find(|it| it.id == id)
            .map(|it| self.to_view(it))
            .ok_or_else(|| "new capture was evicted immediately due to clock skew".to_string())?;
        Ok((view, evicted))
    }

    /// 合并远端条目：绝不因为本地存在 PNG 就覆盖正在上传中的 PendingThumb / ThumbAccepted 状态
    pub fn upsert_remote_item(&mut self, dto: RemoteItemDto, has_local_image: bool) -> Vec<String> {
        if !is_valid_item_id(&dto.id) || self.deleted_ids.iter().any(|d| d == &dto.id) {
            return Vec::new();
        }
        if let Some(existing) = self.items.iter_mut().find(|it| it.id == dto.id) {
            existing.remote_status = dto.status;
            // 若本地仍在待传阶段，保留其上传状态机，不降级/误标 Synced
            if matches!(
                existing.sync_state,
                SyncState::PendingThumb | SyncState::ThumbAccepted
            ) {
                if dto.status == RemoteImageStatus::Ready {
                    existing.sync_state = SyncState::Synced;
                }
            } else if has_local_image && dto.status == RemoteImageStatus::Ready {
                existing.local_file_state = LocalFileState::Ready;
                existing.sync_state = SyncState::Synced;
            } else if has_local_image {
                existing.local_file_state = LocalFileState::Ready;
            } else {
                existing.local_file_state = LocalFileState::Missing;
                existing.sync_state = SyncState::DownloadingImage;
            }
        } else {
            self.items.push(CaptureItem {
                id: dto.id,
                created_at: dto.created_at,
                width: dto.width,
                height: dto.height,
                device_id: dto.device_id,
                remote_status: dto.status,
                local_file_state: if has_local_image {
                    LocalFileState::Ready
                } else {
                    LocalFileState::Missing
                },
                sync_state: if has_local_image && dto.status == RemoteImageStatus::Ready {
                    SyncState::Synced
                } else {
                    SyncState::DownloadingImage
                },
            });
        }
        let evicted = self.sort_and_trim();
        let _ = self.persist();
        evicted
    }

    /// 仅更新本地文件状态（例如后台 PNG 编码完成或原图下载完成），不破坏远端上传状态机
    pub fn set_local_file_state(&mut self, id: &str, file_state: LocalFileState) -> bool {
        let Some(item) = self.items.iter_mut().find(|it| it.id == id) else {
            return false;
        };
        item.local_file_state = file_state;
        if file_state == LocalFileState::Ready
            && item.remote_status == RemoteImageStatus::Ready
            && item.sync_state == SyncState::DownloadingImage
        {
            item.sync_state = SyncState::Synced;
        }
        let _ = self.persist();
        true
    }

    pub fn set_sync_state(
        &mut self,
        id: &str,
        sync_state: SyncState,
        remote_status: Option<RemoteImageStatus>,
    ) -> bool {
        let Some(item) = self.items.iter_mut().find(|it| it.id == id) else {
            return false;
        };
        item.sync_state = sync_state;
        if let Some(rs) = remote_status {
            item.remote_status = rs;
        }
        let _ = self.persist();
        true
    }

    /// 全量对账差集清理：移除本地已同步但远端已删除/淘汰的条目，同时严格保护未上传完成的条目
    pub fn prune_missing_remote(&mut self, remote_ids: &HashSet<String>) -> Vec<String> {
        let mut removed = Vec::new();
        self.items.retain(|it| {
            let keep = remote_ids.contains(&it.id)
                || matches!(
                    it.sync_state,
                    SyncState::LocalOnly
                        | SyncState::PendingThumb
                        | SyncState::ThumbAccepted
                        | SyncState::PendingDelete
                );
            if !keep {
                removed.push(it.id.clone());
            }
            keep
        });
        for id in &removed {
            self.cleanup_files(id);
        }
        if !removed.is_empty() {
            let _ = self.persist();
        }
        removed
    }

    /// 仅当条目真实存在于缓存中时才清理对应文件，杜绝任意路径删除
    pub fn remove_item(&mut self, id: &str, record_pending_delete: bool) -> bool {
        if !is_valid_item_id(id) {
            return false;
        }
        let before = self.items.len();
        self.items.retain(|it| it.id != id);
        let existed = self.items.len() != before;
        if existed {
            self.cleanup_files(id);
        }
        if record_pending_delete && existed && !self.deleted_ids.iter().any(|d| d == id) {
            self.deleted_ids.push(id.to_string());
        }
        if existed {
            let _ = self.persist();
        }
        existed
    }

    pub fn pending_count(&self) -> usize {
        let pending_items = self
            .items
            .iter()
            .filter(|it| {
                matches!(
                    it.sync_state,
                    SyncState::PendingThumb | SyncState::ThumbAccepted | SyncState::PendingDelete
                )
            })
            .count();
        pending_items + self.deleted_ids.len()
    }

    fn to_view(&self, item: &CaptureItem) -> ShelfItemView {
        let img_path = self.image_path(&item.id).ok();
        let image_exists = item.local_file_state == LocalFileState::Ready
            && img_path.as_ref().is_some_and(|p| p.exists());
        let thumb_str = self
            .thumb_path(&item.id)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        ShelfItemView {
            id: item.id.clone(),
            created_at: item.created_at,
            width: item.width,
            height: item.height,
            device_id: item.device_id.clone(),
            remote_status: item.remote_status,
            image_ready: image_exists,
            sync_state: item.sync_state,
            thumb_path: thumb_str,
            image_path: if image_exists {
                img_path.map(|p| p.to_string_lossy().into_owned())
            } else {
                None
            },
        }
    }

    fn sort_and_trim(&mut self) -> Vec<String> {
        self.items
            .sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));

        let mut evicted = Vec::new();
        while self.items.len() > self.limit {
            if let Some(old) = self.items.pop() {
                self.cleanup_files(&old.id);
                evicted.push(old.id);
            }
        }
        evicted
    }

    fn cleanup_files(&self, id: &str) {
        if let Ok(p) = self.image_path(id) {
            let _ = fs::remove_file(p);
        }
        if let Ok(p) = self.thumb_path(id) {
            let _ = fs::remove_file(p);
        }
        if let Ok(p) = self.drag_icon_path(id) {
            let _ = fs::remove_file(p);
        }
    }

    /// 启动时清理历史遗留或异常中断产生的孤儿缓存文件（images/、thumbs/ 与根目录下多余 *.tmp）
    fn cleanup_orphan_files(&self) {
        let active_ids: HashSet<&str> = self.items.iter().map(|it| it.id.as_str()).collect();

        // 1. 清理 thumbs/ 下不在活跃列表中的 *.webp、*.drag.png 与 *.tmp
        if let Ok(entries) = fs::read_dir(self.root_dir.join("thumbs")) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                let is_orphan = if name.ends_with(".tmp") {
                    true
                } else if let Some(id) = name.strip_suffix(".drag.png") {
                    !active_ids.contains(id)
                } else if let Some(id) = name.strip_suffix(".webp") {
                    !active_ids.contains(id)
                } else {
                    false
                };
                if is_orphan {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }

        // 2. 清理 images/ 下不在活跃列表中的 *.png 与 *.tmp
        if let Ok(entries) = fs::read_dir(self.root_dir.join("images")) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                let is_orphan = if name.ends_with(".tmp") {
                    true
                } else if let Some(id) = name.strip_suffix(".png") {
                    !active_ids.contains(id)
                } else {
                    false
                };
                if is_orphan {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }

        // 3. 清理根目录意外中断残留的 index.*.tmp
        if let Ok(entries) = fs::read_dir(&self.root_dir) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                if let Some(name) = file_name.to_str() {
                    if name.starts_with("index.") && name.ends_with(".tmp") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }

    fn persist(&self) -> std::io::Result<()> {
        let payload = IndexFile {
            items: self.items.clone(),
            deleted_ids: self.deleted_ids.clone(),
        };
        let nonce = snapshelf_protocol::new_item_id();
        let tmp = self.root_dir.join(format!("index.{nonce}.tmp"));
        let dst = self.root_dir.join("index.json");
        let raw = serde_json::to_string_pretty(&payload)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, raw)?;
        fs::rename(tmp, dst)?;
        Ok(())
    }

    /// 使用唯一临时文件名原子落盘，避免并发下载/写入冲突
    pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let nonce = snapshelf_protocol::new_item_id();
        let tmp = path.with_extension(format!("{nonce}.tmp"));
        fs::write(&tmp, bytes)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapshelf_protocol::new_item_id;

    #[test]
    fn test_ring_eviction_and_path_validation() {
        let tmp = std::env::temp_dir().join(format!("snapshelf-cache-test-{}", new_item_id()));
        let mut cache = LocalShelfCache::open(tmp.clone(), 5).unwrap();

        assert!(cache.image_path("../escape").is_err());
        assert!(!cache.remove_item("../escape", true));

        let mut ids = Vec::new();
        for i in 0..7 {
            let id = new_item_id();
            let thumb = cache.thumb_path(&id).unwrap();
            let img = cache.image_path(&id).unwrap();
            let drag = cache.drag_icon_path(&id).unwrap();
            LocalShelfCache::write_bytes_atomic(&thumb, b"webp").unwrap();
            LocalShelfCache::write_bytes_atomic(&img, b"png").unwrap();
            LocalShelfCache::write_bytes_atomic(&drag, b"dragpng").unwrap();

            cache
                .insert_local_item(CaptureItem {
                    id: id.clone(),
                    created_at: 1000 + i as i64,
                    width: 800,
                    height: 600,
                    device_id: "dev1".into(),
                    remote_status: RemoteImageStatus::Uploading,
                    local_file_state: LocalFileState::Ready,
                    sync_state: SyncState::PendingThumb,
                })
                .unwrap();
            ids.push(id);
        }

        assert_eq!(cache.list_views().len(), 5);
        assert_eq!(cache.list_views()[0].id, ids[6]);
        assert!(!cache.image_path(&ids[0]).unwrap().exists());
        assert!(!cache.thumb_path(&ids[0]).unwrap().exists());
        assert!(!cache.drag_icon_path(&ids[0]).unwrap().exists());
        assert!(cache.image_path(&ids[6]).unwrap().exists());
        assert!(cache.drag_icon_path(&ids[6]).unwrap().exists());

        // 验证离线删除对账差集不会误删 PendingThumb，但会清理远端已删的 Synced 条目及其拖拽预览图
        cache.set_sync_state(&ids[5], SyncState::Synced, Some(RemoteImageStatus::Ready));
        let remote_keep: HashSet<String> = [ids[6].clone()].into_iter().collect();
        let pruned = cache.prune_missing_remote(&remote_keep);
        assert_eq!(pruned, vec![ids[5].clone()]);
        assert!(!cache.drag_icon_path(&ids[5]).unwrap().exists());
        assert!(cache.contains(&ids[6]));
        assert!(cache.contains(&ids[4])); // PendingThumb 保留

        // 验证重启加载时自动清理历史孤儿 *.drag.png / *.png / *.webp / *.tmp，同时保留活跃条目文件
        let orphan_id = new_item_id();
        let orphan_drag = tmp.join("thumbs").join(format!("{orphan_id}.drag.png"));
        let orphan_webp = tmp.join("thumbs").join(format!("{orphan_id}.webp"));
        let orphan_png = tmp.join("images").join(format!("{orphan_id}.png"));
        let orphan_tmp = tmp.join("index.stale.tmp");
        LocalShelfCache::write_bytes_atomic(&orphan_drag, b"orphan").unwrap();
        LocalShelfCache::write_bytes_atomic(&orphan_webp, b"orphan").unwrap();
        LocalShelfCache::write_bytes_atomic(&orphan_png, b"orphan").unwrap();
        fs::write(&orphan_tmp, b"tmp").unwrap();
        let _reopened = LocalShelfCache::open(tmp.clone(), 5).unwrap();
        assert!(!orphan_drag.exists());
        assert!(!orphan_webp.exists());
        assert!(!orphan_png.exists());
        assert!(!orphan_tmp.exists());
        assert!(cache.drag_icon_path(&ids[6]).unwrap().exists());
        assert!(cache.image_path(&ids[6]).unwrap().exists());

        let _ = fs::remove_dir_all(tmp);
    }
}
