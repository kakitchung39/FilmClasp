use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    /// 模式 B（默认）：裸 IP 内置自签名 TLS，启动自动打印 SHA-256 指纹
    SelfSigned,
    /// 模式 A：前面有 Caddy / Nginx 反向代理自动管理域名或 IP HTTPS 证书
    PlainBehindProxy,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
    pub data_dir: PathBuf,
    pub tls_mode: TlsMode,
    /// 自签证书附加 SAN（可选，填入公网 IP 或域名）
    pub tls_san: Option<String>,
    /// 单张原图最大上传体积（默认 32 MB）
    pub max_image_bytes: usize,
}

impl ServerConfig {
    pub fn from_env() -> Self {
        let bind_raw = std::env::var("SNAPSHELF_BIND").unwrap_or_else(|_| "0.0.0.0:8443".into());
        let bind_addr: SocketAddr = bind_raw
            .parse()
            .expect("SNAPSHELF_BIND must be a valid host:port");

        let data_dir = std::env::var("SNAPSHELF_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("./data"));

        let tls_mode = match std::env::var("SNAPSHELF_TLS_MODE")
            .unwrap_or_else(|_| "self_signed".into())
            .to_ascii_lowercase()
            .as_str()
        {
            "plain" | "proxy" => TlsMode::PlainBehindProxy,
            _ => TlsMode::SelfSigned,
        };

        let tls_san = std::env::var("SNAPSHELF_TLS_SAN")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let max_image_bytes = std::env::var("SNAPSHELF_MAX_IMAGE_MB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(32)
            .saturating_mul(1024 * 1024);

        Self {
            bind_addr,
            data_dir,
            tls_mode,
            tls_san,
            max_image_bytes,
        }
    }
}
