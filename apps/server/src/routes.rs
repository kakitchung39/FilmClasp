use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, put};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use snapshelf_protocol::{
    is_valid_item_id, AccountSettings, ItemsListResponse, RemoteImageStatus, RemoteItemDto,
    UpdateSettingsRequest, WsClientMessage, WsEvent, MAX_THUMB_BYTES,
};
use tokio::sync::{broadcast, mpsc};
use tower_http::trace::TraceLayer;

use crate::db::Store;
use crate::ws::WsHub;

pub struct ServerState {
    pub store: Arc<Store>,
    pub hub: WsHub,
    pub max_image_bytes: usize,
}

pub fn build_router(state: Arc<ServerState>) -> Router {
    let max_body = state.max_image_bytes;
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/items", get(list_items_handler).post(upload_stage1_handler))
        .route(
            "/api/items/{id}/image",
            put(upload_stage2_image_handler).get(get_image_handler),
        )
        .route("/api/items/{id}/thumb", get(get_thumb_handler))
        .route("/api/items/{id}", delete(delete_item_handler))
        .route("/api/settings", put(update_settings_handler))
        .route("/api/ws", get(ws_upgrade_handler))
        .layer(DefaultBodyLimit::max(max_body))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn header_device_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-device-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

async fn list_items_handler(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ItemsListResponse>, StatusCode> {
    let (items, settings) = state
        .store
        .list_items()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(ItemsListResponse { items, settings }))
}

/// 阶段 1 上传：接收元数据与几十 KB WebP 缩略图，原子写盘并广播 ItemCreated（携带 origin_device_id）
async fn upload_stage1_handler(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<RemoteItemDto>), (StatusCode, String)> {
    let mut id = String::new();
    let mut created_at: i64 = chrono::Utc::now().timestamp_millis();
    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut device_id = header_device_id(&headers).unwrap_or_else(|| "unknown".into());
    let mut thumb_bytes: Option<Bytes> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("multipart error: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "id" => id = field.text().await.unwrap_or_default(),
            "created_at" => {
                if let Ok(v) = field.text().await.unwrap_or_default().parse::<i64>() {
                    created_at = v;
                }
            }
            "width" => {
                if let Ok(v) = field.text().await.unwrap_or_default().parse::<u32>() {
                    width = v;
                }
            }
            "height" => {
                if let Ok(v) = field.text().await.unwrap_or_default().parse::<u32>() {
                    height = v;
                }
            }
            "device_id" => {
                let text = field.text().await.unwrap_or_default();
                if !text.trim().is_empty() {
                    device_id = text;
                }
            }
            "thumb" => {
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|e| (StatusCode::BAD_REQUEST, format!("thumb read error: {e}")))?;
                thumb_bytes = Some(bytes);
            }
            _ => {}
        }
    }

    if !is_valid_item_id(&id) || width == 0 || height == 0 {
        return Err((StatusCode::BAD_REQUEST, "invalid item metadata".into()));
    }
    let Some(thumb) = thumb_bytes.filter(|b| !b.is_empty() && b.len() <= MAX_THUMB_BYTES) else {
        return Err((StatusCode::BAD_REQUEST, "missing or oversized thumb".into()));
    };

    let now = chrono::Utc::now().timestamp_millis();
    if created_at > now + 5 * 60 * 1000 {
        created_at = now;
    }

    let thumb_path = state.store.thumb_path(&id);
    write_file_atomic(&thumb_path, &thumb)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("write thumb failed: {e}")))?;

    let dto = RemoteItemDto {
        id,
        created_at,
        width,
        height,
        device_id: device_id.clone(),
        status: RemoteImageStatus::Uploading,
    };

    let (resolved, evicted) = state
        .store
        .insert_stage1_item(&dto)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    state.hub.broadcast(&WsEvent::ItemCreated {
        item: resolved.clone(),
        origin_device_id: Some(device_id.clone()),
    });
    for old_id in evicted {
        state.hub.broadcast(&WsEvent::ItemDeleted {
            id: old_id,
            origin_device_id: Some(device_id.clone()),
        });
    }

    Ok((StatusCode::CREATED, Json(resolved)))
}

/// 阶段 2 上传：原子落盘完整无损 PNG 原图，仅在 DB 确认条目仍存在并更新成功后广播 ItemReady
async fn upload_stage2_image_handler(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, (StatusCode, String)> {
    if !is_valid_item_id(&id) || body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "invalid image payload".into()));
    }
    if state.store.get_item_status(&id).is_none() {
        return Err((StatusCode::NOT_FOUND, "item not found".into()));
    }

    let img_path = state.store.image_path(&id);
    write_file_atomic(&img_path, &body)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("write image failed: {e}")))?;

    let updated = state
        .store
        .mark_item_ready(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    if !updated {
        state.store.cleanup_disk_files(&id);
        return Err((StatusCode::NOT_FOUND, "item deleted during upload".into()));
    }

    state.hub.broadcast(&WsEvent::ItemReady {
        id,
        origin_device_id: header_device_id(&headers),
    });

    Ok(StatusCode::OK)
}

async fn get_thumb_handler(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    if !is_valid_item_id(&id) || state.store.get_item_status(&id).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let bytes = tokio::fs::read(state.store.thumb_path(&id))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/webp")], bytes).into_response())
}

async fn get_image_handler(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    if !is_valid_item_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    match state.store.get_item_status(&id) {
        Some(RemoteImageStatus::Ready) => {}
        Some(RemoteImageStatus::Uploading) => return Err(StatusCode::CONFLICT),
        None => return Err(StatusCode::NOT_FOUND),
    }
    let bytes = tokio::fs::read(state.store.image_path(&id))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/png")], bytes).into_response())
}

async fn delete_item_handler(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    if !is_valid_item_id(&id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let deleted = state
        .store
        .delete_item(&id)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if deleted {
        state.hub.broadcast(&WsEvent::ItemDeleted {
            id,
            origin_device_id: header_device_id(&headers),
        });
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

async fn update_settings_handler(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<AccountSettings>, StatusCode> {
    let origin = header_device_id(&headers);
    let (settings, evicted) = state
        .store
        .update_shelf_limit(req.shelf_limit)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    state.hub.broadcast(&WsEvent::SettingsUpdated {
        settings: settings.clone(),
        origin_device_id: origin.clone(),
    });
    for old_id in evicted {
        state.hub.broadcast(&WsEvent::ItemDeleted {
            id: old_id,
            origin_device_id: origin.clone(),
        });
    }
    Ok(Json(settings))
}

async fn ws_upgrade_handler(
    State(state): State<Arc<ServerState>>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, state))
}

async fn handle_ws_connection(socket: WebSocket, state: Arc<ServerState>) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = state.hub.subscribe();
    let (direct_tx, mut direct_rx) = mpsc::channel::<String>(16);

    let send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                direct = direct_rx.recv() => {
                    let Some(payload) = direct else { break };
                    if sink.send(Message::Text(payload.into())).await.is_err() {
                        break;
                    }
                }
                bcast = rx.recv() => {
                    match bcast {
                        Ok(payload) => {
                            if sink.send(Message::Text(payload.into())).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if let Ok(txt) = serde_json::to_string(&WsEvent::ResyncRequired) {
                                if sink.send(Message::Text(txt.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        if let Message::Text(text) = msg {
            if let Ok(WsClientMessage::Ping { ts }) = serde_json::from_str(&text) {
                if let Ok(pong) = serde_json::to_string(&WsEvent::Pong { ts }) {
                    let _ = direct_tx.try_send(pong);
                }
            }
        }
    }

    send_task.abort();
}

async fn write_file_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let nonce = snapshelf_protocol::new_item_id();
    let tmp = path.with_extension(format!("{nonce}.tmp"));
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await
}
