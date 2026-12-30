use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use futures_util::{SinkExt, StreamExt};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::Client;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
};
use snapshelf_protocol::{
    format_cert_fingerprint, is_valid_item_id, verify_fingerprint, AccountSettings,
    ItemsListResponse, LocalFileState, RemoteImageStatus, SyncState, UpdateSettingsRequest,
    WsClientMessage, WsEvent, MAX_IMAGE_BYTES, MAX_THUMB_BYTES,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_tls_with_config, Connector};
use tracing::{info, warn};
use url::Url;

use crate::cache::LocalShelfCache;
use crate::state::{AppState, SyncStatusDto};

pub const EVENT_SHELF_ITEMS_UPDATED: &str = "snapshelf://shelf-items-updated";
pub const EVENT_SYNC_STATUS_CHANGED: &str = "snapshelf://sync-status";

#[derive(Debug)]
pub enum SyncCommand {
    /// 登录或服务器变更后重建连接并立即全量对账
    Reconnect,
    /// 退出登录并断开 WSS
    Disconnect,
    /// 推进单条截图的两阶段上传（仅在满足前置条件时执行 Stage 1 / Stage 2）
    AdvanceUpload { item_id: String },
    /// 同步删除某张截图
    DeleteItem { item_id: String },
    /// 同步账号级 N 张上限
    UpdateShelfLimit { shelf_limit: usize },
    /// 按需下载某张远端原图（去重在途任务）
    EnsureImageDownloaded { item_id: String },
    /// 手动立即全量对账
    ReconcileNow,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerProbeResult {
    pub reachable: bool,
    pub latency_ms: u64,
    pub tls_trusted_by_system: bool,
    pub cert_fingerprint: Option<String>,
    pub message: String,
}

/// 仅用于无凭据 `GET /healthz` 探测：捕获裸 IP 自签服务端叶证书 SHA-256 指纹供用户首次一键确认（TOFU）
#[derive(Debug)]
struct CapturingCertVerifier {
    captured_fingerprint: Arc<Mutex<Option<String>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for CapturingCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let fp = format_cert_fingerprint(end_entity.as_ref());
        if let Ok(mut g) = self.captured_fingerprint.lock() {
            *g = Some(fp);
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 探测跨设备同步服务器连通性（支持正式域名 CA 证书与裸 IP 自签证书 TOFU 指纹捕获，绝不发送任何账号密码）
pub async fn probe_sync_server(server_url: &str) -> Result<ServerProbeResult, String> {
    let base = normalize_https_base_url(server_url)?;
    let health_url = format!("{base}/healthz");
    let started = Instant::now();

    // 1. 先尝试标准系统根证书校验（正式域名 HTTPS）
    if let Ok(standard_client) = build_http_client("") {
        if let Ok(resp) = standard_client
            .get(&health_url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            let latency_ms = started.elapsed().as_millis() as u64;
            if resp.status().is_success() {
                return Ok(ServerProbeResult {
                    reachable: true,
                    latency_ms,
                    tls_trusted_by_system: true,
                    cert_fingerprint: None,
                    message: format!("正式 HTTPS 连通正常（{latency_ms}ms），无需填写指纹"),
                });
            }
            return Ok(ServerProbeResult {
                reachable: false,
                latency_ms,
                tls_trusted_by_system: true,
                cert_fingerprint: None,
                message: format!("服务器已响应但状态异常（HTTP {}）", resp.status().as_u16()),
            });
        }
    }

    // 2. 若标准根证书失败，使用只读 /healthz 握手捕获裸 IP 自签证书指纹
    let captured = Arc::new(Mutex::new(None));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(CapturingCertVerifier {
        captured_fingerprint: captured.clone(),
        provider: provider.clone(),
    });
    let tls_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 初始化失败: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let probe_client = Client::builder()
        .use_preconfigured_tls(tls_cfg)
        .https_only(true)
        .redirect(RedirectPolicy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| format!("探测客户端创建失败: {e}"))?;

    let started2 = Instant::now();
    match probe_client.get(&health_url).send().await {
        Ok(resp) => {
            let latency_ms = started2.elapsed().as_millis() as u64;
            let fp = captured.lock().ok().and_then(|g| g.clone());
            if resp.status().is_success() {
                Ok(ServerProbeResult {
                    reachable: true,
                    latency_ms,
                    tls_trusted_by_system: false,
                    cert_fingerprint: fp,
                    message: format!("检测到自签证书服务端（{latency_ms}ms），可一键信任并填入指纹"),
                })
            } else {
                Ok(ServerProbeResult {
                    reachable: false,
                    latency_ms,
                    tls_trusted_by_system: false,
                    cert_fingerprint: fp,
                    message: format!("服务端口已通但健康检查返回 HTTP {}", resp.status().as_u16()),
                })
            }
        }
        Err(e) => {
            let latency_ms = started2.elapsed().as_millis() as u64;
            let hint = if e.is_timeout() {
                "连接超时：请检查腾讯云防火墙/安全组是否放行端口"
            } else if e.is_connect() {
                "无法建立 TCP/TLS 连接：请核对 IP/域名、端口与服务端是否已启动"
            } else {
                "网络探测失败"
            };
            Ok(ServerProbeResult {
                reachable: false,
                latency_ms,
                tls_trusted_by_system: false,
                cert_fingerprint: None,
                message: format!("{hint}（{e}）"),
            })
        }
    }
}

/// 自定义 SHA-256 证书指纹校验器：支持腾讯云无域名裸 IP 自签名 HTTPS/WSS，同时校验握手签名防 MITM
#[derive(Debug)]
struct FingerprintCertVerifier {
    expected_fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for FingerprintCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if verify_fingerprint(end_entity.as_ref(), &self.expected_fingerprint) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::General(
                "TLS certificate SHA-256 fingerprint mismatch".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn normalize_https_base_url(raw: &str) -> Result<String, String> {
    let parsed = Url::parse(raw.trim()).map_err(|e| format!("服务器地址格式无效: {e}"))?;
    if parsed.scheme() != "https" {
        return Err("服务端地址必须使用 https:// 加密协议".into());
    }
    if parsed.host_str().is_none() {
        return Err("服务器地址缺少有效主机名或 IP".into());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

pub fn build_tls_config(cert_fingerprint: &str) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let fp = cert_fingerprint.trim();

    let cfg = if fp.is_empty() {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("tls protocol init error: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth()
    } else {
        let verifier = Arc::new(FingerprintCertVerifier {
            expected_fingerprint: fp.to_string(),
            provider: provider.clone(),
        });
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("tls protocol init error: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth()
    };

    Ok(Arc::new(cfg))
}

/// 强制仅 HTTPS 且禁止 HTTP 重定向，防止凭据/截图被重定向泄露到第三方源
pub fn build_http_client(cert_fingerprint: &str) -> Result<Client, String> {
    let tls_cfg = build_tls_config(cert_fingerprint)?;
    Client::builder()
        .use_preconfigured_tls((*tls_cfg).clone())
        .https_only(true)
        .redirect(RedirectPolicy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("http client build error: {e}"))
}

/// 连接前校验服务器地址、HTTPS 证书/指纹与同步接口可用性，并读取远端相架容量配置
pub async fn verify_server_connection(
    server_url: &str,
    cert_fingerprint: &str,
) -> Result<AccountSettings, String> {
    let base = normalize_https_base_url(server_url)?;
    let client = build_http_client(cert_fingerprint)?;
    let resp = client
        .get(format!("{base}/api/items"))
        .send()
        .await
        .map_err(|e| format!("无法连接服务端（请检查地址或自签证书指纹）: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("服务端响应异常 ({status}): {body}"));
    }

    let list = resp
        .json::<ItemsListResponse>()
        .await
        .map_err(|e| format!("解析服务端响应失败（请确认服务端版本一致）: {e}"))?;
    Ok(list.settings)
}

/// 锁外派发相架更新事件（修复 C01 MutexGuard 生命周期并缩短持锁时间）
pub fn emit_shelf_updated(app: &AppHandle) {
    let state = app.state::<AppState>();
    let views = {
        let Ok(cache) = state.cache.lock() else {
            return;
        };
        cache.list_views()
    };
    let _ = app.emit(EVENT_SHELF_ITEMS_UPDATED, views);
}

pub fn update_sync_status(
    app: &AppHandle,
    connected: bool,
    configured: bool,
    server_url: String,
    last_error: Option<String>,
) {
    let state = app.state::<AppState>();
    let pending_count = state.cache.lock().map(|c| c.pending_count()).unwrap_or(0);
    let next = SyncStatusDto {
        connected,
        configured,
        server_url,
        last_error,
        pending_count,
    };
    if let Ok(mut guard) = state.sync_status.write() {
        *guard = next.clone();
    }
    let _ = app.emit(EVENT_SYNC_STATUS_CHANGED, next);
}

/// 启动后台同步工作循环：两阶段上传推进 + WSS 实时接收 + 心跳超时 + 定时补偿重试 + 全量差集对账
pub fn spawn_sync_worker(app: AppHandle, mut cmd_rx: UnboundedReceiver<SyncCommand>) {
    tauri::async_runtime::spawn(async move {
        let mut backoff_secs = 1u64;

        loop {
            let (server_url, cert_fp, self_device_id, session_epoch) = {
                let state = app.state::<AppState>();
                let cfg = state.config.read().unwrap();
                (
                    cfg.server_url.trim_end_matches('/').to_string(),
                    cfg.cert_fingerprint.clone(),
                    cfg.device_id.clone(),
                    state.current_cache_epoch(),
                )
            };

            if server_url.is_empty() {
                update_sync_status(&app, false, false, String::new(), None);
                match cmd_rx.recv().await {
                    Some(SyncCommand::Reconnect) => {
                        backoff_secs = 1;
                        continue;
                    }
                    Some(_) => continue,
                    None => return,
                }
            }

            let base_url = match normalize_https_base_url(&server_url) {
                Ok(u) => u,
                Err(err) => {
                    update_sync_status(&app, false, true, server_url.clone(), Some(err));
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            };

            update_sync_status(&app, false, true, base_url.clone(), None);

            let ws_url = base_url.replacen("https://", "wss://", 1) + "/api/ws";
            let tls_cfg = match build_tls_config(&cert_fp) {
                Ok(c) => c,
                Err(err) => {
                    update_sync_status(&app, false, true, base_url.clone(), Some(err));
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
            };

            let ws_req = match ws_url.into_client_request() {
                Ok(r) => r,
                Err(e) => {
                    update_sync_status(&app, false, true, base_url.clone(), Some(e.to_string()));
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
            };

            let connect_res = tokio::time::timeout(
                Duration::from_secs(12),
                connect_async_tls_with_config(ws_req, None, false, Some(Connector::Rustls(tls_cfg))),
            )
            .await;

            let ws_stream = match connect_res {
                Ok(Ok((stream, _))) => {
                    backoff_secs = 1;
                    info!("Connected to FilmClasp sync server: {base_url}");
                    update_sync_status(&app, true, true, base_url.clone(), None);
                    stream
                }
                Ok(Err(e)) => {
                    warn!("Sync WS connect failed: {e}");
                    update_sync_status(
                        &app,
                        false,
                        true,
                        base_url.clone(),
                        Some(format!("连接失败: {e}")),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                            backoff_secs = (backoff_secs * 2).min(30);
                        }
                        cmd = cmd_rx.recv() => {
                            if cmd.is_none() { return; }
                            backoff_secs = 1;
                        }
                    }
                    continue;
                }
                Err(_) => {
                    update_sync_status(&app, false, true, base_url.clone(), Some("连接超时".into()));
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
            };

            let Ok(http) = build_http_client(&cert_fp) else {
                continue;
            };

            if let Err(err) =
                reconcile_all(&app, &http, &base_url, &self_device_id, session_epoch).await
            {
                warn!("Reconcile failed: {err}");
                update_sync_status(&app, true, true, base_url.clone(), Some(err));
            }

            let (mut ws_sink, mut ws_read) = ws_stream.split();
            let mut ping_interval = tokio::time::interval(Duration::from_secs(20));
            let mut retry_interval = tokio::time::interval(Duration::from_secs(12));
            let mut last_pong_at = Instant::now();

            loop {
                tokio::select! {
                    _ = ping_interval.tick() => {
                        if last_pong_at.elapsed() > Duration::from_secs(60) {
                            warn!("WS heartbeat timeout, forcing reconnect");
                            break;
                        }
                        let ping = WsClientMessage::Ping { ts: chrono::Utc::now().timestamp_millis() };
                        if let Ok(txt) = serde_json::to_string(&ping) {
                            if ws_sink.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ = retry_interval.tick() => {
                        retry_pending_queue(&app, &http, &base_url, &self_device_id, session_epoch).await;
                    }
                    msg = ws_read.next() => {
                        match msg {
                            Some(Ok(Message::Text(text))) => {
                                last_pong_at = Instant::now();
                                if let Ok(evt) = serde_json::from_str::<WsEvent>(&text) {
                                    handle_ws_event(
                                        &app,
                                        &http,
                                        &base_url,
                                        &self_device_id,
                                        session_epoch,
                                        evt,
                                    ).await;
                                }
                            }
                            Some(Ok(Message::Close(_))) | None => break,
                            Some(Err(e)) => {
                                warn!("WS stream error: {e}");
                                break;
                            }
                            _ => {}
                        }
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(SyncCommand::Reconnect) | Some(SyncCommand::Disconnect) => {
                                let _ = ws_sink.close().await;
                                break;
                            }
                            Some(SyncCommand::AdvanceUpload { item_id }) => {
                                if let Err(err) = advance_item_upload(&app, &http, &base_url, &self_device_id, &item_id, session_epoch).await {
                                    warn!("Advance upload failed for {item_id}: {err}");
                                    update_sync_status(&app, true, true, base_url.clone(), Some(err));
                                }
                            }
                            Some(SyncCommand::DeleteItem { item_id }) => {
                                if let Err(err) = delete_remote_item(&app, &http, &base_url, &self_device_id, &item_id, session_epoch).await {
                                    warn!("Remote delete failed for {item_id}: {err}");
                                }
                            }
                            Some(SyncCommand::UpdateShelfLimit { shelf_limit }) => {
                                if let Err(err) = push_remote_settings(&http, &base_url, &self_device_id, shelf_limit).await {
                                    warn!("Push settings failed: {err}");
                                    update_sync_status(&app, true, true, base_url.clone(), Some(err));
                                }
                            }
                            Some(SyncCommand::EnsureImageDownloaded { item_id }) => {
                                spawn_dedup_image_download(app.clone(), http.clone(), base_url.clone(), item_id, session_epoch);
                            }
                            Some(SyncCommand::ReconcileNow) => {
                                if let Err(err) = reconcile_all(&app, &http, &base_url, &self_device_id, session_epoch).await {
                                    warn!("Manual reconcile failed: {err}");
                                    update_sync_status(&app, true, true, base_url.clone(), Some(err));
                                } else {
                                    update_sync_status(&app, true, true, base_url.clone(), None);
                                }
                            }
                            None => return,
                        }
                    }
                }
            }

            update_sync_status(
                &app,
                false,
                true,
                base_url.clone(),
                Some("连接断开，正在重连".into()),
            );
        }
    });
}

async fn retry_pending_queue(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    device_id: &str,
    expected_epoch: u64,
) {
    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return;
    }
    let (pending_deletes, pending_uploads) = {
        let cache = state.cache.lock().unwrap();
        let deletes = cache.pending_delete_ids().to_vec();
        let uploads: Vec<String> = cache
            .list_raw()
            .iter()
            .filter(|i| {
                matches!(
                    i.sync_state,
                    SyncState::PendingThumb | SyncState::ThumbAccepted
                )
            })
            .map(|i| i.id.clone())
            .collect();
        (deletes, uploads)
    };

    for id in pending_deletes {
        let _ = delete_remote_item(app, http, server_url, device_id, &id, expected_epoch).await;
    }
    for id in pending_uploads {
        let _ = advance_item_upload(app, http, server_url, device_id, &id, expected_epoch).await;
    }
}

async fn handle_ws_event(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    self_device_id: &str,
    expected_epoch: u64,
    evt: WsEvent,
) {
    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return;
    }

    match evt {
        WsEvent::ItemCreated {
            item,
            origin_device_id,
        } => {
            if origin_device_id.as_deref() == Some(self_device_id) {
                return;
            }
            if !is_valid_item_id(&item.id) {
                return;
            }
            let id = item.id.clone();
            let already_ready = {
                let cache = state.cache.lock().unwrap();
                cache.image_path(&id).is_ok_and(|p| p.exists())
            };
            if download_remote_thumb(app, http, server_url, &id, expected_epoch)
                .await
                .is_ok()
            {
                if state.current_cache_epoch() != expected_epoch {
                    return;
                }
                {
                    let mut cache = state.cache.lock().unwrap();
                    cache.upsert_remote_item(item.clone(), already_ready);
                }
                emit_shelf_updated(app);
                crate::peek_shelf_temporarily(app);
                if item.status == RemoteImageStatus::Ready && !already_ready {
                    spawn_dedup_image_download(
                        app.clone(),
                        http.clone(),
                        server_url.to_string(),
                        id,
                        expected_epoch,
                    );
                }
            }
        }
        WsEvent::ItemReady {
            id,
            origin_device_id,
        } => {
            if origin_device_id.as_deref() == Some(self_device_id) || !is_valid_item_id(&id) {
                return;
            }
            {
                let mut cache = state.cache.lock().unwrap();
                if let Some(existing) = cache.get(&id).cloned() {
                    cache.set_sync_state(&id, existing.sync_state, Some(RemoteImageStatus::Ready));
                }
            }
            spawn_dedup_image_download(
                app.clone(),
                http.clone(),
                server_url.to_string(),
                id,
                expected_epoch,
            );
        }
        WsEvent::ItemDeleted {
            id,
            origin_device_id,
        } => {
            if origin_device_id.as_deref() == Some(self_device_id) || !is_valid_item_id(&id) {
                return;
            }
            {
                let mut cache = state.cache.lock().unwrap();
                cache.remove_item(&id, false);
            }
            emit_shelf_updated(app);
        }
        WsEvent::SettingsUpdated {
            settings,
            origin_device_id,
        } => {
            if origin_device_id.as_deref() == Some(self_device_id) {
                return;
            }
            apply_remote_settings(app, settings);
        }
        WsEvent::ResyncRequired => {
            let _ = reconcile_all(app, http, server_url, self_device_id, expected_epoch).await;
        }
        WsEvent::Pong { .. } => {}
    }
}

fn apply_remote_settings(app: &AppHandle, settings: AccountSettings) {
    let state = app.state::<AppState>();
    {
        let mut cfg = state.config.write().unwrap();
        cfg.shelf_limit = snapshelf_protocol::clamp_shelf_limit(settings.shelf_limit);
        let _ = crate::config::save_config(&state.data_dir, &cfg);
    }
    {
        let mut cache = state.cache.lock().unwrap();
        cache.set_limit(settings.shelf_limit);
    }
    emit_shelf_updated(app);
}

/// 重连全量差集对账：先回放离线删除与待传队列，再拉取远端列表补齐新增并删除远端已删的 Synced 条目
async fn reconcile_all(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    device_id: &str,
    expected_epoch: u64,
) -> Result<(), String> {
    retry_pending_queue(app, http, server_url, device_id, expected_epoch).await;

    let resp = http
        .get(format!("{server_url}/api/items"))
        .header("X-Device-Id", device_id)
        .send()
        .await
        .map_err(|e| format!("reconcile list failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("reconcile status {}", resp.status()));
    }

    let list: ItemsListResponse = resp
        .json()
        .await
        .map_err(|e| format!("reconcile parse failed: {e}"))?;

    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return Ok(());
    }

    apply_remote_settings(app, list.settings);

    let remote_ids: HashSet<String> = list
        .items
        .iter()
        .filter(|d| is_valid_item_id(&d.id))
        .map(|d| d.id.clone())
        .collect();

    {
        let mut cache = state.cache.lock().unwrap();
        cache.prune_missing_remote(&remote_ids);
    }

    for dto in list.items {
        if !is_valid_item_id(&dto.id) {
            continue;
        }
        let (has_thumb, has_img) = {
            let cache = state.cache.lock().unwrap();
            (
                cache.thumb_path(&dto.id).is_ok_and(|p| p.exists()),
                cache.image_path(&dto.id).is_ok_and(|p| p.exists()),
            )
        };
        if !has_thumb {
            let _ = download_remote_thumb(app, http, server_url, &dto.id, expected_epoch).await;
        }
        if state.current_cache_epoch() != expected_epoch {
            return Ok(());
        }
        {
            let mut cache = state.cache.lock().unwrap();
            cache.upsert_remote_item(dto.clone(), has_img);
        }
        if dto.status == RemoteImageStatus::Ready && !has_img {
            spawn_dedup_image_download(
                app.clone(),
                http.clone(),
                server_url.to_string(),
                dto.id,
                expected_epoch,
            );
        }
    }

    emit_shelf_updated(app);
    Ok(())
}

async fn advance_item_upload(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    device_id: &str,
    item_id: &str,
    expected_epoch: u64,
) -> Result<(), String> {
    if !is_valid_item_id(item_id) {
        return Ok(());
    }
    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return Ok(());
    }

    let snapshot = {
        let cache = state.cache.lock().unwrap();
        cache.get(item_id).cloned()
    };
    let Some(mut item) = snapshot else {
        return Ok(());
    };

    if item.sync_state == SyncState::PendingThumb {
        let thumb_path = {
            let cache = state.cache.lock().unwrap();
            cache.thumb_path(item_id)?
        };
        let thumb_bytes = tokio::fs::read(&thumb_path)
            .await
            .map_err(|e| format!("read thumb failed: {e}"))?;

        let form = Form::new()
            .text("id", item.id.clone())
            .text("created_at", item.created_at.to_string())
            .text("width", item.width.to_string())
            .text("height", item.height.to_string())
            .text("device_id", item.device_id.clone())
            .part(
                "thumb",
                Part::bytes(thumb_bytes)
                    .file_name(format!("{}.webp", item.id))
                    .mime_str("image/webp")
                    .unwrap(),
            );

        let resp = http
            .post(format!("{server_url}/api/items"))
            .header("X-Device-Id", device_id)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("stage1 thumb upload error: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("stage1 thumb upload rejected: {}", resp.status()));
        }

        if state.current_cache_epoch() != expected_epoch {
            return Ok(());
        }
        {
            let mut cache = state.cache.lock().unwrap();
            if !cache.set_sync_state(item_id, SyncState::ThumbAccepted, Some(RemoteImageStatus::Uploading)) {
                return Ok(());
            }
            if let Some(updated) = cache.get(item_id).cloned() {
                item = updated;
            }
        }
        emit_shelf_updated(app);
    }

    if item.sync_state == SyncState::ThumbAccepted && item.local_file_state == LocalFileState::Ready {
        let image_path = {
            let cache = state.cache.lock().unwrap();
            cache.image_path(item_id)?
        };
        if !image_path.exists() {
            return Ok(());
        }
        let png_bytes = tokio::fs::read(&image_path)
            .await
            .map_err(|e| format!("read png failed: {e}"))?;

        let resp = http
            .put(format!("{server_url}/api/items/{item_id}/image"))
            .header("X-Device-Id", device_id)
            .header("Content-Type", "image/png")
            .body(png_bytes)
            .send()
            .await
            .map_err(|e| format!("stage2 image upload error: {e}"))?;

        if resp.status().as_u16() == 404 {
            if state.current_cache_epoch() == expected_epoch {
                let mut cache = state.cache.lock().unwrap();
                cache.set_sync_state(item_id, SyncState::PendingThumb, Some(RemoteImageStatus::Uploading));
            }
            return Err("stage2 received 404, rewound to stage1".into());
        }

        if !resp.status().is_success() {
            return Err(format!("stage2 image upload rejected: {}", resp.status()));
        }

        if state.current_cache_epoch() != expected_epoch {
            return Ok(());
        }
        {
            let mut cache = state.cache.lock().unwrap();
            cache.set_sync_state(item_id, SyncState::Synced, Some(RemoteImageStatus::Ready));
        }
        emit_shelf_updated(app);
    }

    Ok(())
}

fn spawn_dedup_image_download(
    app: AppHandle,
    http: Client,
    server_url: String,
    item_id: String,
    expected_epoch: u64,
) {
    if !is_valid_item_id(&item_id) {
        return;
    }
    {
        let state = app.state::<AppState>();
        let mut inflight = state.in_flight_downloads.lock().unwrap();
        if !inflight.insert(item_id.clone()) {
            return;
        }
    }

    tauri::async_runtime::spawn(async move {
        let _ = download_remote_image(&app, &http, &server_url, &item_id, expected_epoch).await;
        let state = app.state::<AppState>();
        if let Ok(mut inflight) = state.in_flight_downloads.lock() {
            inflight.remove(&item_id);
        };
    });
}

async fn download_remote_thumb(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    item_id: &str,
    expected_epoch: u64,
) -> Result<(), String> {
    if !is_valid_item_id(item_id) {
        return Err("invalid item id".into());
    }
    let resp = http
        .get(format!("{server_url}/api/items/{item_id}/thumb"))
        .send()
        .await
        .map_err(|e| format!("thumb download error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("thumb download status {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("thumb bytes error: {e}"))?;
    if bytes.len() > MAX_THUMB_BYTES {
        return Err("remote thumbnail exceeds safety limit".into());
    }

    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return Ok(());
    }
    let thumb_path = {
        let cache = state.cache.lock().unwrap();
        cache.thumb_path(item_id)?
    };
    LocalShelfCache::write_bytes_atomic(&thumb_path, &bytes)
        .map_err(|e| format!("write thumb failed: {e}"))
}

async fn download_remote_image(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    item_id: &str,
    expected_epoch: u64,
) -> Result<(), String> {
    if !is_valid_item_id(item_id) {
        return Err("invalid item id".into());
    }
    let resp = http
        .get(format!("{server_url}/api/items/{item_id}/image"))
        .send()
        .await
        .map_err(|e| format!("image download error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("image download status {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("image bytes error: {e}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("remote image exceeds safety limit".into());
    }

    let state = app.state::<AppState>();
    if state.current_cache_epoch() != expected_epoch {
        return Ok(());
    }

    let image_path = {
        let cache = state.cache.lock().unwrap();
        if !cache.contains(item_id) {
            return Ok(());
        }
        cache.image_path(item_id)?
    };
    LocalShelfCache::write_bytes_atomic(&image_path, &bytes)
        .map_err(|e| format!("write image failed: {e}"))?;

    if state.current_cache_epoch() != expected_epoch {
        let _ = std::fs::remove_file(&image_path);
        return Ok(());
    }
    {
        let mut cache = state.cache.lock().unwrap();
        if cache.contains(item_id) {
            cache.set_local_file_state(item_id, LocalFileState::Ready);
            cache.set_sync_state(item_id, SyncState::Synced, Some(RemoteImageStatus::Ready));
        } else {
            let _ = std::fs::remove_file(&image_path);
        }
    }
    emit_shelf_updated(app);
    Ok(())
}

async fn delete_remote_item(
    app: &AppHandle,
    http: &Client,
    server_url: &str,
    device_id: &str,
    item_id: &str,
    expected_epoch: u64,
) -> Result<(), String> {
    if !is_valid_item_id(item_id) {
        return Ok(());
    }
    let resp = http
        .delete(format!("{server_url}/api/items/{item_id}"))
        .header("X-Device-Id", device_id)
        .send()
        .await
        .map_err(|e| format!("remote delete error: {e}"))?;

    if resp.status().is_success() || resp.status().as_u16() == 404 {
        let state = app.state::<AppState>();
        if state.current_cache_epoch() == expected_epoch {
            let mut cache = state.cache.lock().unwrap();
            cache.clear_pending_delete(item_id);
        }
        return Ok(());
    }
    Err(format!("remote delete rejected: {}", resp.status()))
}

async fn push_remote_settings(
    http: &Client,
    server_url: &str,
    device_id: &str,
    shelf_limit: usize,
) -> Result<(), String> {
    let resp = http
        .put(format!("{server_url}/api/settings"))
        .header("X-Device-Id", device_id)
        .json(&UpdateSettingsRequest { shelf_limit })
        .send()
        .await
        .map_err(|e| format!("push settings failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("push settings rejected: {}", resp.status()));
    }
    Ok(())
}
