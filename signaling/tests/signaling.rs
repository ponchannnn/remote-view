//! 実際に WebSocket で接続して、認証・presence・中継を確認する。

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use remote_view_signaling::{router, Config};
use serde_json::{json, Value};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const TOKEN: &str = "test-token";
const WAIT: Duration = Duration::from_secs(5);

async fn start(adjust: impl FnOnce(&mut Config)) -> String {
    let mut config = Config::new(TOKEN.into());
    adjust(&mut config);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(config)).await });
    url
}

struct Client(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Client {
    async fn open(url: &str) -> Self {
        Self(connect_async(url).await.unwrap().0)
    }

    async fn register(url: &str, role: &str, id: &str) -> Self {
        let mut client = Self::open(url).await;
        client.send(register_message(role, id)).await;
        assert_eq!(client.recv().await, json!({"type": "registered", "id": id}));
        client
    }

    async fn send(&mut self, message: Value) {
        self.send_raw(&message.to_string()).await;
    }

    async fn send_raw(&mut self, text: &str) {
        self.0.send(Message::text(text)).await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        loop {
            match timeout(WAIT, self.0.next()).await.expect("no message") {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).unwrap(),
                Some(Ok(Message::Ping(_))) => {}
                other => panic!("expected text, got {other:?}"),
            }
        }
    }

    async fn expect_error(&mut self, code: &str) {
        let message = self.recv().await;
        assert_eq!(message["type"], "error", "{message}");
        assert_eq!(message["code"], code);
    }

    async fn expect_senders(&mut self, ids: &[&str]) {
        let message = self.recv().await;
        assert_eq!(message["type"], "sender-list", "{message}");
        let actual: Vec<_> = message["senders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(actual, ids);
    }

    async fn expect_closed(&mut self) {
        match timeout(WAIT, self.0.next()).await.expect("not closed") {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => {}
            other => panic!("expected close, got {other:?}"),
        }
    }
}

fn register_message(role: &str, id: &str) -> Value {
    json!({"type": "register", "protocolVersion": 1, "role": role, "id": id, "token": TOKEN})
}

/// sender と receiver を接続し、セッションを開始する。
async fn start_session(url: &str) -> (Client, Client, String) {
    let mut sender = Client::register(url, "sender", "pc").await;
    let mut receiver = Client::register(url, "receiver", "laptop").await;
    receiver.expect_senders(&["pc"]).await;
    receiver
        .send(json!({"type": "connect-request", "senderId": "pc"}))
        .await;
    let request = sender.recv().await;
    assert_eq!(request["type"], "connect-request");
    let session = request["sessionId"].as_str().unwrap().to_owned();
    (sender, receiver, session)
}

#[tokio::test]
async fn rejects_unauthenticated_clients() {
    let url = start(|_| {}).await;
    let mut wrong_token = register_message("sender", "pc");
    wrong_token["token"] = json!("wrong");
    let mut wrong_version = register_message("sender", "pc");
    wrong_version["protocolVersion"] = json!(999);

    for (first_message, code) in [
        (wrong_token.to_string(), "unauthorized"),
        (
            json!({"type": "connect-request", "senderId": "pc"}).to_string(),
            "unauthorized",
        ),
        (wrong_version.to_string(), "unsupported-version"),
        (register_message("sender", "").to_string(), "bad-message"),
        ("not json".into(), "bad-message"),
    ] {
        let mut client = Client::open(&url).await;
        client.send_raw(&first_message).await;
        client.expect_error(code).await;
        client.expect_closed().await;
    }

    // 拒否されたクライアントは presence に残らない。
    let mut receiver = Client::register(&url, "receiver", "laptop").await;
    receiver.expect_senders(&[]).await;
}

#[tokio::test]
async fn closes_when_register_never_arrives() {
    let url = start(|c| c.register_timeout = Duration::from_millis(50)).await;
    let mut client = Client::open(&url).await;
    client.expect_error("unauthorized").await;
    client.expect_closed().await;
}

#[tokio::test]
async fn limits_only_unauthenticated_connections() {
    let url = start(|c| c.max_unauthenticated = 2).await;
    // 認証が済んだ接続は数えない。
    let mut clients = vec![];
    for i in 0..4 {
        clients.push(Client::register(&url, "sender", &format!("pc{i}")).await);
    }

    let waiting = [Client::open(&url).await, Client::open(&url).await];
    assert!(connect_async(&url).await.is_err());

    drop(waiting);
    let mut reopened = connect_async(&url).await;
    for _ in 0..50 {
        if reopened.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        reopened = connect_async(&url).await;
    }
    assert!(reopened.is_ok());
}

#[tokio::test]
async fn relays_handshake_in_both_directions() {
    let url = start(|_| {}).await;
    let (mut sender, mut receiver, session) = start_session(&url).await;
    let candidate = json!({
        "type": "ice-candidate",
        "sessionId": session,
        "candidate": {"candidate": "candidate:1", "sdpMid": "0", "sdpMLineIndex": 0},
    });

    let offer = json!({"type": "offer", "sessionId": session, "sdp": "offer-sdp"});
    sender.send(offer.clone()).await;
    assert_eq!(receiver.recv().await, offer);

    let answer = json!({"type": "answer", "sessionId": session, "sdp": "answer-sdp"});
    receiver.send(answer.clone()).await;
    assert_eq!(sender.recv().await, answer);

    sender.send(candidate.clone()).await;
    assert_eq!(receiver.recv().await, candidate);
    receiver.send(candidate.clone()).await;
    assert_eq!(sender.recv().await, candidate);

    let closed = json!({"type": "session-closed", "sessionId": session});
    receiver.send(closed.clone()).await;
    assert_eq!(sender.recv().await, closed);
    sender.send(candidate).await;
    sender.expect_error("session-not-found").await;
}

#[tokio::test]
async fn outsiders_cannot_use_a_session() {
    let url = start(|_| {}).await;
    let (_sender, mut receiver, session) = start_session(&url).await;
    let mut outsider = Client::register(&url, "sender", "other").await;
    receiver.expect_senders(&["other", "pc"]).await;

    outsider
        .send(json!({"type": "offer", "sessionId": session, "sdp": "x"}))
        .await;
    outsider.expect_error("session-not-found").await;
    outsider
        .send(json!({"type": "session-closed", "sessionId": session}))
        .await;
    outsider.expect_error("session-not-found").await;
}

#[tokio::test]
async fn reports_invalid_requests_without_disconnecting() {
    let url = start(|_| {}).await;
    let mut receiver = Client::register(&url, "receiver", "laptop").await;
    receiver.expect_senders(&[]).await;

    receiver
        .send(json!({"type": "connect-request", "senderId": "pc"}))
        .await;
    receiver.expect_error("sender-not-found").await;
    receiver.send_raw("not json").await;
    receiver.expect_error("bad-message").await;
    receiver
        .send(json!({"type": "offer", "sessionId": "s", "sdp": "x"}))
        .await;
    receiver.expect_error("bad-message").await;
}

#[tokio::test]
async fn disconnect_updates_presence_and_notifies_peer() {
    let url = start(|_| {}).await;
    let (sender, mut receiver, session) = start_session(&url).await;
    drop(sender);

    let closed = receiver.recv().await;
    assert_eq!(closed["type"], "session-closed");
    assert_eq!(closed["sessionId"], session);
    receiver.expect_senders(&[]).await;
}

#[tokio::test]
async fn reconnecting_sender_replaces_the_old_connection() {
    let url = start(|_| {}).await;
    let mut old = Client::register(&url, "sender", "pc").await;
    let mut new = Client::register(&url, "sender", "pc").await;
    old.expect_closed().await;

    // 古い接続の後始末で、新しい登録が消えないこと。
    let mut receiver = Client::register(&url, "receiver", "laptop").await;
    receiver.expect_senders(&["pc"]).await;
    receiver
        .send(json!({"type": "connect-request", "senderId": "pc"}))
        .await;
    assert_eq!(new.recv().await["type"], "connect-request");
}

#[tokio::test]
async fn drops_silent_connections_but_keeps_responsive_ones() {
    let url = start(|c| {
        c.ping_interval = Duration::from_millis(50);
        c.idle_timeout = Duration::from_millis(500);
    })
    .await;
    // 読み出しを止めたクライアントは Pong を返さない。
    let _silent = Client::register(&url, "sender", "silent").await;
    let mut receiver = Client::register(&url, "receiver", "laptop").await;
    receiver.expect_senders(&["silent"]).await;
    receiver.expect_senders(&[]).await;

    // receiver は読み続けている（Pong を返す）ので、猶予を過ぎても切断されない。
    assert!(timeout(Duration::from_secs(1), receiver.recv())
        .await
        .is_err());
    receiver.send_raw("not json").await;
    receiver.expect_error("bad-message").await;
}
