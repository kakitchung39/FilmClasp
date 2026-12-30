mod config;
mod db;
mod routes;
mod tls;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum_server::tls_rustls::RustlsConfig;
use snapshelf_protocol::WsEvent;
use tracing::info;

use crate::config::{ServerConfig, TlsMode};
use crate::db::Store;
use crate::routes::{build_router, ServerState};
use crate::tls::ensure_self_signed_tls;
use crate::ws::WsHub;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("snapshelf_server=info,tower_http=info")
        .init();

    let cfg = ServerConfig::from_env();
    let store = Arc::new(Store::open(&cfg.data_dir).expect("failed to initialize SQLite store"));

    let state = Arc::new(ServerState {
        store,
        hub: WsHub::new(),
        max_image_bytes: cfg.max_image_bytes,
    });

    // 后台定期清理超过 5 分钟仍停留在 uploading 状态的残缺条目
    let cleaner_state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let purged = cleaner_state.store.purge_stale_uploading(5 * 60 * 1000);
            if !purged.is_empty() {
                info!("Purged {} stale incomplete uploads", purged.len());
                for id in purged {
                    cleaner_state.hub.broadcast(&WsEvent::ItemDeleted {
                        id,
                        origin_device_id: None,
                    });
                }
            }
        }
    });

    let app = build_router(state);

    match cfg.tls_mode {
        TlsMode::SelfSigned => {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let material = ensure_self_signed_tls(&cfg.data_dir, cfg.tls_san.as_deref())
                .expect("failed to prepare self-signed TLS cert");
            info!("====================================================================");
            info!("FilmClasp Server running in Self-Signed HTTPS/WSS mode (免账号直连)");
            info!("Listen Address      : https://{}", cfg.bind_addr);
            info!("SHA-256 Fingerprint : {}", material.sha256_fingerprint);
            info!("====================================================================");

            let rustls_cfg = RustlsConfig::from_pem_file(&material.cert_path, &material.key_path)
                .await
                .expect("failed to load TLS PEM files");

            axum_server::bind_rustls(cfg.bind_addr, rustls_cfg)
                .serve(app.into_make_service())
                .await
                .expect("HTTPS server exited with error");
        }
        TlsMode::PlainBehindProxy => {
            info!(
                "FilmClasp Server listening on http://{} (behind HTTPS reverse proxy, direct mode)",
                cfg.bind_addr
            );
            axum_server::bind(cfg.bind_addr)
                .serve(app.into_make_service())
                .await
                .expect("HTTP server exited with error");
        }
    }
}
