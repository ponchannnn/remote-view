//! presence 管理と握手の中継だけを行うシグナリングサーバー。仕様は `docs/protocol.md`。

mod connection;
mod hub;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    extract::{ws::WebSocketUpgrade, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use hub::Hub;
use tokio::sync::Semaphore;

const MAX_MESSAGE_SIZE: usize = 256 * 1024;

pub struct Config {
    pub token: String,
    /// 接続から `register` が届くまでの猶予。
    pub register_timeout: Duration,
    /// 認証が済んでいない接続の上限。
    pub max_unauthenticated: usize,
    pub ping_interval: Duration,
    /// この時間何も受信しなければ切断とみなす。
    pub idle_timeout: Duration,
}

impl Config {
    pub fn new(token: String) -> Self {
        Self {
            token,
            register_timeout: Duration::from_secs(5),
            max_unauthenticated: 64,
            ping_interval: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(75),
        }
    }
}

struct AppState {
    config: Config,
    hub: Mutex<Hub>,
    unauthenticated: Arc<Semaphore>,
}

pub fn router(config: Config) -> Router {
    let state = Arc::new(AppState {
        unauthenticated: Arc::new(Semaphore::new(config.max_unauthenticated)),
        config,
        hub: Mutex::default(),
    });
    Router::new()
        .route("/ws", get(upgrade))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state)
}

async fn upgrade(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Ok(permit) = state.unauthenticated.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Tunnel 経由では、接続元のアドレスはこのヘッダでしかわからない。
    let origin = headers
        .get("cf-connecting-ip")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("local")
        .to_owned();
    ws.max_message_size(MAX_MESSAGE_SIZE)
        .max_frame_size(MAX_MESSAGE_SIZE)
        .on_upgrade(move |socket| connection::handle(socket, state, origin, permit))
}
