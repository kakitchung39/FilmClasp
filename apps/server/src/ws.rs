use snapshelf_protocol::WsEvent;
use tokio::sync::broadcast;

/// 个人自建单空间 WebSocket 实时事件广播中心
pub struct WsHub {
    tx: broadcast::Sender<String>,
}

impl WsHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    pub fn broadcast(&self, event: &WsEvent) {
        if let Ok(payload) = serde_json::to_string(event) {
            let _ = self.tx.send(payload);
        }
    }
}
