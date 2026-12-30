use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use snapshelf_protocol::{
    clamp_shelf_limit, is_valid_item_id, AccountSettings, RemoteImageStatus, RemoteItemDto,
    DEFAULT_SHELF_LIMIT,
};

pub struct Store {
    conn: Mutex<Connection>,
    data_dir: PathBuf,
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir.join("thumbs"))
            .map_err(|e| format!("create thumbs dir failed: {e}"))?;
        fs::create_dir_all(data_dir.join("images"))
            .map_err(|e| format!("create images dir failed: {e}"))?;

        let db_path = data_dir.join("filmclasp.db");
        let conn = Connection::open(&db_path).map_err(|e| format!("open sqlite failed: {e}"))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                shelf_limit INTEGER NOT NULL DEFAULT 8
            );
            INSERT OR IGNORE INTO settings (id, shelf_limit) VALUES (1, 8);

            CREATE TABLE IF NOT EXISTS items (
                id TEXT PRIMARY KEY,
                created_at INTEGER NOT NULL,
                upload_started_at INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                device_id TEXT NOT NULL,
                status TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_items_created
                ON items(created_at DESC, id DESC);
            ",
        )
        .map_err(|e| format!("sqlite migration failed: {e}"))?;

        Ok(Self {
            conn: Mutex::new(conn),
            data_dir: data_dir.to_path_buf(),
        })
    }

    pub fn thumb_path(&self, item_id: &str) -> PathBuf {
        self.data_dir.join("thumbs").join(format!("{item_id}.webp"))
    }

    pub fn image_path(&self, item_id: &str) -> PathBuf {
        self.data_dir.join("images").join(format!("{item_id}.png"))
    }

    pub fn get_shelf_limit(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        let limit: i64 = conn
            .query_row("SELECT shelf_limit FROM settings WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap_or(DEFAULT_SHELF_LIMIT as i64);
        clamp_shelf_limit(limit as usize)
    }

    pub fn list_items(&self) -> Result<(Vec<RemoteItemDto>, AccountSettings), String> {
        let conn = self.conn.lock().unwrap();
        let limit: i64 = conn
            .query_row("SELECT shelf_limit FROM settings WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap_or(DEFAULT_SHELF_LIMIT as i64);

        let mut stmt = conn
            .prepare(
                "SELECT id, created_at, width, height, device_id, status
                 FROM items
                 ORDER BY created_at DESC, id DESC",
            )
            .map_err(|e| format!("prepare list failed: {e}"))?;

        let rows = stmt
            .query_map([], |r| {
                let status_str: String = r.get(5)?;
                let status = if status_str == "ready" {
                    RemoteImageStatus::Ready
                } else {
                    RemoteImageStatus::Uploading
                };
                Ok(RemoteItemDto {
                    id: r.get(0)?,
                    created_at: r.get(1)?,
                    width: r.get(2)?,
                    height: r.get(3)?,
                    device_id: r.get(4)?,
                    status,
                })
            })
            .map_err(|e| format!("query list failed: {e}"))?;

        let mut items = Vec::new();
        for row in rows {
            if let Ok(item) = row {
                items.push(item);
            }
        }

        Ok((
            items,
            AccountSettings {
                shelf_limit: clamp_shelf_limit(limit as usize),
            },
        ))
    }

    /// 阶段 1 幂等入库（已 Ready 条目绝不降级回 Uploading）
    pub fn insert_stage1_item(
        &self,
        dto: &RemoteItemDto,
    ) -> Result<(RemoteItemDto, Vec<String>), String> {
        let now = chrono::Utc::now().timestamp_millis();
        let shelf_limit = self.get_shelf_limit();
        let (final_status, evicted) = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO items (id, created_at, upload_started_at, width, height, device_id, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'uploading')
                 ON CONFLICT(id) DO UPDATE SET
                   width = excluded.width,
                   height = excluded.height,
                   upload_started_at = CASE WHEN items.status = 'ready' THEN items.upload_started_at ELSE excluded.upload_started_at END",
                params![
                    dto.id,
                    dto.created_at,
                    now,
                    dto.width,
                    dto.height,
                    dto.device_id
                ],
            )
            .map_err(|e| format!("insert item failed: {e}"))?;

            let st: String = conn
                .query_row(
                    "SELECT status FROM items WHERE id = ?1",
                    params![dto.id],
                    |r| r.get(0),
                )
                .map_err(|e| format!("query item status failed: {e}"))?;

            let evicted = self.trim_excess_db_only(&conn, shelf_limit)?;
            (st, evicted)
        };

        for old_id in &evicted {
            self.cleanup_disk_files(old_id);
        }

        let mut resolved = dto.clone();
        resolved.status = if final_status == "ready" {
            RemoteImageStatus::Ready
        } else {
            RemoteImageStatus::Uploading
        };
        Ok((resolved, evicted))
    }

    pub fn mark_item_ready(&self, item_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        let updated = conn
            .execute(
                "UPDATE items SET status = 'ready' WHERE id = ?1",
                params![item_id],
            )
            .map_err(|e| format!("mark ready failed: {e}"))?;
        Ok(updated > 0)
    }

    pub fn get_item_status(&self, item_id: &str) -> Option<RemoteImageStatus> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT status FROM items WHERE id = ?1",
            params![item_id],
            |r| {
                let s: String = r.get(0)?;
                Ok(if s == "ready" {
                    RemoteImageStatus::Ready
                } else {
                    RemoteImageStatus::Uploading
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn delete_item(&self, item_id: &str) -> Result<bool, String> {
        let affected = {
            let conn = self.conn.lock().unwrap();
            conn.execute("DELETE FROM items WHERE id = ?1", params![item_id])
                .map_err(|e| format!("delete item failed: {e}"))?
        };
        if affected > 0 {
            self.cleanup_disk_files(item_id);
        }
        Ok(affected > 0)
    }

    pub fn update_shelf_limit(
        &self,
        new_limit: usize,
    ) -> Result<(AccountSettings, Vec<String>), String> {
        let clamped = clamp_shelf_limit(new_limit);
        let evicted = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE settings SET shelf_limit = ?1 WHERE id = 1",
                params![clamped as i64],
            )
            .map_err(|e| format!("update shelf limit failed: {e}"))?;
            self.trim_excess_db_only(&conn, clamped)?
        };
        for old_id in &evicted {
            self.cleanup_disk_files(old_id);
        }
        Ok((AccountSettings { shelf_limit: clamped }, evicted))
    }

    /// 基于服务端记录的 upload_started_at 清理残缺上传
    pub fn purge_stale_uploading(&self, max_age_ms: i64) -> Vec<String> {
        let cutoff = chrono::Utc::now().timestamp_millis() - max_age_ms;
        let stale = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = match conn.prepare(
                "SELECT id FROM items WHERE status = 'uploading' AND upload_started_at < ?1",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = match stmt.query_map(params![cutoff], |r| r.get::<_, String>(0)) {
                Ok(r) => r,
                Err(_) => return Vec::new(),
            };
            let ids: Vec<String> = rows.flatten().collect();
            for id in &ids {
                let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
            }
            ids
        };

        for id in &stale {
            self.cleanup_disk_files(id);
        }
        stale
    }

    fn trim_excess_db_only(
        &self,
        conn: &Connection,
        limit: usize,
    ) -> Result<Vec<String>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM items
                 ORDER BY created_at DESC, id DESC
                 LIMIT -1 OFFSET ?1",
            )
            .map_err(|e| format!("prepare trim failed: {e}"))?;
        let rows = stmt
            .query_map(params![limit as i64], |r| r.get::<_, String>(0))
            .map_err(|e| format!("query trim failed: {e}"))?;
        let evicted: Vec<String> = rows.flatten().collect();
        for id in &evicted {
            let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
        }
        Ok(evicted)
    }

    pub fn cleanup_disk_files(&self, item_id: &str) {
        if !is_valid_item_id(item_id) {
            return;
        }
        let _ = fs::remove_file(self.thumb_path(item_id));
        let _ = fs::remove_file(self.image_path(item_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapshelf_protocol::new_item_id;

    #[test]
    fn test_stage1_stage2_monotonicity_and_eviction() {
        let dir = std::env::temp_dir().join(format!("filmclasp_srv_{}", new_item_id()));
        let store = Store::open(&dir).expect("open store");

        let shared_id = new_item_id();
        let dto = RemoteItemDto {
            id: shared_id.clone(),
            created_at: 1_767_000_000_000,
            width: 800,
            height: 600,
            device_id: "mac-1".into(),
            status: RemoteImageStatus::Uploading,
        };
        let (first, _) = store.insert_stage1_item(&dto).unwrap();
        assert_eq!(first.status, RemoteImageStatus::Uploading);
        assert!(store.mark_item_ready(&shared_id).unwrap());

        // 重复提交 Stage 1 不得把已 Ready 条目降级回 Uploading
        let (again, _) = store.insert_stage1_item(&dto).unwrap();
        assert_eq!(again.status, RemoteImageStatus::Ready);

        // 调整容量为 5，写入 6 条触发最旧淘汰
        store.update_shelf_limit(5).unwrap();
        for i in 1..=6 {
            let d = RemoteItemDto {
                id: new_item_id(),
                created_at: 1_767_000_000_000 + i * 1000,
                width: 640,
                height: 480,
                device_id: "win-1".into(),
                status: RemoteImageStatus::Uploading,
            };
            store.insert_stage1_item(&d).unwrap();
        }
        let (items, settings) = store.list_items().unwrap();
        assert_eq!(settings.shelf_limit, 5);
        assert_eq!(items.len(), 5);

        let _ = fs::remove_dir_all(&dir);
    }
}
