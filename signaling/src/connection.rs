//! WebSocket 1本ごとの処理。認証を済ませてから [`Hub`](crate::hub::Hub) に登録する。

use std::{sync::Arc, time::Duration};

use axum::{
    body::Bytes,
    extract::ws::{Message, WebSocket},
};
use remote_view_protocol::{ErrorCode, Role, SignalingMessage, PROTOCOL_VERSION};
use subtle::ConstantTimeEq;
use tokio::{
    sync::OwnedSemaphorePermit,
    time::{interval_at, sleep_until, timeout, Instant},
};

use crate::AppState;

/// 相手が受信しないまま接続だけ残った場合に、タスクが止まり続けるのを防ぐ。
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

struct Registration {
    role: Role,
    id: String,
    name: Option<String>,
}

/// `permit` は認証が済むか、接続を終えるまで持つ。
pub async fn handle(
    mut socket: WebSocket,
    state: Arc<AppState>,
    origin: String,
    permit: OwnedSemaphorePermit,
) {
    let received = timeout(state.config.register_timeout, receive_text(&mut socket)).await;
    let result = match received {
        Ok(Some(text)) => authenticate(&text, &state.config.token),
        Ok(None) => return,
        Err(_) => Err((ErrorCode::Unauthorized, "register timed out".to_owned())),
    };
    match result {
        Ok(registration) => {
            drop(permit);
            tracing::info!("authenticated from {origin:?}");
            serve(&mut socket, &state, registration).await;
        }
        Err((code, message)) => {
            tracing::warn!("registration rejected from {origin:?}: {code:?}");
            send(&mut socket, &error(code, message)).await;
        }
    }
    let _ = timeout(SEND_TIMEOUT, socket.send(Message::Close(None))).await;
}

async fn receive_text(socket: &mut WebSocket) -> Option<String> {
    loop {
        match socket.recv().await?.ok()? {
            Message::Text(text) => return Some(text.to_string()),
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Binary(_) | Message::Close(_) => return None,
        }
    }
}

fn authenticate(text: &str, expected: &str) -> Result<Registration, (ErrorCode, String)> {
    let message = serde_json::from_str(text).map_err(|e| (ErrorCode::BadMessage, e.to_string()))?;
    let SignalingMessage::Register {
        protocol_version,
        role,
        id,
        name,
        token,
    } = message
    else {
        return Err((ErrorCode::Unauthorized, "register first".into()));
    };
    if !bool::from(token.as_bytes().ct_eq(expected.as_bytes())) {
        return Err((ErrorCode::Unauthorized, "invalid token".into()));
    }
    if protocol_version != PROTOCOL_VERSION {
        return Err((
            ErrorCode::UnsupportedVersion,
            format!("expected {PROTOCOL_VERSION}"),
        ));
    }
    if id.is_empty() {
        return Err((ErrorCode::BadMessage, "id is empty".into()));
    }
    Ok(Registration { role, id, name })
}

async fn serve(socket: &mut WebSocket, state: &AppState, registration: Registration) {
    let Registration { role, id, name } = registration;
    tracing::info!("connected: {role:?} {id:?}");
    let (conn, mut outgoing) = state.hub.lock().unwrap().register(role, id.clone(), name);

    let ping_interval = state.config.ping_interval;
    let mut ping = interval_at(Instant::now() + ping_interval, ping_interval);
    let mut last_received = Instant::now();

    loop {
        tokio::select! {
            // None は Hub 側から外された（同じ ID の再接続など）ことを示す。
            message = outgoing.recv() => match message {
                Some(message) => if !send(socket, &message).await { break },
                None => break,
            },
            received = socket.recv() => {
                let Some(Ok(message)) = received else { break };
                last_received = Instant::now();
                let text = match message {
                    Message::Text(text) => text,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Binary(_) => {
                        let reply = error(ErrorCode::BadMessage, "binary is not supported".into());
                        if !send(socket, &reply).await { break }
                        continue;
                    }
                };
                match serde_json::from_str(&text) {
                    Ok(message) => state.hub.lock().unwrap().handle(conn, message),
                    Err(e) => {
                        let reply = error(ErrorCode::BadMessage, e.to_string());
                        if !send(socket, &reply).await { break }
                    }
                }
            }
            _ = ping.tick() => {
                let ping = socket.send(Message::Ping(Bytes::new()));
                if !matches!(timeout(SEND_TIMEOUT, ping).await, Ok(Ok(()))) { break }
            }
            _ = sleep_until(last_received + state.config.idle_timeout) => break,
        }
    }

    state.hub.lock().unwrap().unregister(conn);
    tracing::info!("disconnected: {role:?} {id:?}");
}

/// 送信できなければ false。
async fn send(socket: &mut WebSocket, message: &SignalingMessage) -> bool {
    let text = serde_json::to_string(message).expect("protocol messages are serializable");
    matches!(
        timeout(SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

fn error(code: ErrorCode, message: String) -> SignalingMessage {
    SignalingMessage::Error {
        code,
        message,
        session_id: None,
    }
}
