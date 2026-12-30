use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MIN_SHELF_LIMIT: usize = 5;
pub const MAX_SHELF_LIMIT: usize = 10;
pub const DEFAULT_SHELF_LIMIT: usize = 8;
/// 640px 宽 WebP 缩略图：在 280px 放大预览卡片 @2x Retina 下达到满锐度，避免悬停解码 4K PNG 卡顿
pub const THUMB_MAX_WIDTH: u32 = 640;
pub const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// 限制相架保留张数到 [5, 10]
pub fn clamp_shelf_limit(value: usize) -> usize {
    value.clamp(MIN_SHELF_LIMIT, MAX_SHELF_LIMIT)
}

/// 生成单调递增的时间有序全局 ID (UUIDv7)
pub fn new_item_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// 严格校验截图条目 ID（客户端与服务端共用，杜绝路径穿越与非法文件名）
pub fn is_valid_item_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok()
}

/// 标准化 TLS 证书 SHA-256 指纹格式：大写十六进制，以冒号分隔
pub fn format_cert_fingerprint(der_bytes: &[u8]) -> String {
    let digest = Sha256::digest(der_bytes);
    let upper = hex::encode_upper(digest);
    upper
        .as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(":")
}

/// 规范化用户输入的指纹字符串（移除空格/冒号/连字符并转大写），用于比对
pub fn normalize_fingerprint(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// 校验服务端下发证书 DER 是否匹配用户绑定的指纹
pub fn verify_fingerprint(der_bytes: &[u8], expected: &str) -> bool {
    let actual = normalize_fingerprint(&format_cert_fingerprint(der_bytes));
    let target = normalize_fingerprint(expected);
    !target.is_empty() && target.len() == 64 && actual == target
}

/// 根据服务器地址生成稳定的本地隔离命名空间标识（切换服务器互不串库）
pub fn server_namespace_key(server_url: &str) -> String {
    let normalized_url = server_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let digest = Sha256::digest(normalized_url.as_bytes());
    hex::encode(&digest[..12])
}

/// 服务端原图就绪状态（支撑两阶段上传）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteImageStatus {
    /// 第一阶段已完成：元数据与缩略图已落盘，原图仍在上传
    Uploading,
    /// 第二阶段已完成：无损 PNG 原图已就绪
    Ready,
}

/// 本地原图文件状态（与远端同步状态正交解耦，防止本地 PNG 落盘被误判为远端已同步）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalFileState {
    Encoding,
    Downloading,
    Ready,
    Failed,
    Missing,
}

/// 远端同步状态机
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// 纯本地模式下创建的截图，不自动上传到之后登录的新账号
    LocalOnly,
    /// 等待阶段 1 上传（元数据 + WebP 缩略图）
    PendingThumb,
    /// 阶段 1 已获服务端确认，等待阶段 2 原图上传
    ThumbAccepted,
    /// 远端条目，本地正在下载原图
    DownloadingImage,
    /// 服务端与本地均已同步就绪
    Synced,
    /// 离线删除，等待重连后通知服务端
    PendingDelete,
}

/// 客户端本地索引中的截图元数据条目
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureItem {
    pub id: String,
    /// UTC 毫秒时间戳
    pub created_at: i64,
    pub width: u32,
    pub height: u32,
    pub device_id: String,
    pub remote_status: RemoteImageStatus,
    pub local_file_state: LocalFileState,
    pub sync_state: SyncState,
}

/// 同步队列配置
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSettings {
    pub shelf_limit: usize,
}

impl Default for AccountSettings {
    fn default() -> Self {
        Self {
            shelf_limit: DEFAULT_SHELF_LIMIT,
        }
    }
}

/// GET /api/items 响应（全量对账，上限最多 10 条）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemsListResponse {
    pub items: Vec<RemoteItemDto>,
    pub settings: AccountSettings,
}

/// 服务端返回的精简条目 DTO
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteItemDto {
    pub id: String,
    pub created_at: i64,
    pub width: u32,
    pub height: u32,
    pub device_id: String,
    pub status: RemoteImageStatus,
}

/// PUT /api/settings 请求
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSettingsRequest {
    pub shelf_limit: usize,
}

/// WebSocket 实时广播事件（携带来源设备 ID，避免上传端自广播覆盖本地状态）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    ItemCreated {
        item: RemoteItemDto,
        origin_device_id: Option<String>,
    },
    ItemReady {
        id: String,
        origin_device_id: Option<String>,
    },
    ItemDeleted {
        id: String,
        origin_device_id: Option<String>,
    },
    SettingsUpdated {
        settings: AccountSettings,
        origin_device_id: Option<String>,
    },
    /// 当广播通道发生 Lagged 丢消息时，通知客户端触发全量对账
    ResyncRequired,
    Pong {
        ts: i64,
    },
}

/// WebSocket 客户端上行帧
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsClientMessage {
    Ping { ts: i64 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clamp_shelf_limit() {
        assert_eq!(clamp_shelf_limit(1), MIN_SHELF_LIMIT);
        assert_eq!(clamp_shelf_limit(5), 5);
        assert_eq!(clamp_shelf_limit(8), 8);
        assert_eq!(clamp_shelf_limit(10), 10);
        assert_eq!(clamp_shelf_limit(99), MAX_SHELF_LIMIT);
    }

    #[test]
    fn test_item_id_validation() {
        let valid = new_item_id();
        assert!(is_valid_item_id(&valid));
        assert!(!is_valid_item_id("../etc/passwd"));
        assert!(!is_valid_item_id("not-a-uuid"));
        assert!(!is_valid_item_id(""));
    }

    #[test]
    fn test_fingerprint_formatting_and_verification() {
        let sample = b"snapshelf-test-cert-der";
        let fp = format_cert_fingerprint(sample);
        assert_eq!(fp.split(':').count(), 32);
        assert!(verify_fingerprint(sample, &fp));
        assert!(verify_fingerprint(sample, &fp.to_lowercase().replace(':', " ")));
        assert!(!verify_fingerprint(sample, "deadbeef"));
        assert!(!verify_fingerprint(b"other-cert", &fp));
    }

    #[test]
    fn test_server_namespace_isolation() {
        let a = server_namespace_key("https://sync.example.com/filmclasp/");
        let a2 = server_namespace_key("https://sync.example.com/filmclasp");
        let b = server_namespace_key("https://other.example.com/filmclasp");
        assert_eq!(a, a2);
        assert_ne!(a, b);
    }

    #[test]
    fn test_ws_event_serialization_roundtrip() {
        let evt = WsEvent::ItemCreated {
            item: RemoteItemDto {
                id: new_item_id(),
                created_at: 1_767_000_000_000,
                width: 1920,
                height: 1080,
                device_id: "mac-arm64".into(),
                status: RemoteImageStatus::Uploading,
            },
            origin_device_id: Some("mac-arm64".into()),
        };
        let raw = serde_json::to_string(&evt).unwrap();
        let parsed: WsEvent = serde_json::from_str(&raw).unwrap();
        assert_eq!(evt, parsed);
    }
}
