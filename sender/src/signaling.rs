//! signaling サーバーへの常時接続。切れたら指数バックオフで再接続する。

use std::{collections::HashMap, time::Duration};

use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use remote_view_protocol::{Role, SignalingMessage, PROTOCOL_VERSION};
use tokio::{
    sync::mpsc,
    time::{timeout, timeout_at, Instant},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::{
    config::{self, Config},
    session::{self, SessionInput},
    update,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// サーバーは30秒ごとに Ping を送る。これだけ途絶えたら回線断とみなす。
const IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

pub async fn run() {
    let mut backoff = MIN_BACKOFF;
    loop {
        // 接続のたびに読むので、設定ファイルの修正は再起動しなくても反映される。
        let config = config::wait_until_valid().await;
        if let Err(e) = connect(&config, &mut backoff).await {
            tracing::warn!("signaling: {e:#}");
        }
        tracing::info!("signaling: {}秒後に再接続します", backoff.as_secs());
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// 接続が切れるまで処理を続ける。登録に成功したらバックオフを初期化する。
async fn connect(config: &Config, backoff: &mut Duration) -> Result<()> {
    let (socket, _) = timeout(CONNECT_TIMEOUT, connect_async(&config.signaling_url))
        .await
        .context("接続がタイムアウトしました")?
        .context("接続できません")?;
    let (mut writer, mut reader) = socket.split();

    // セッションはこの接続より長生きする。接続が切れても、確立済みの P2P は続く。
    let mut sessions: HashMap<String, mpsc::UnboundedSender<SessionInput>> = HashMap::new();
    let (outgoing, mut outgoing_rx) = mpsc::unbounded_channel();
    outgoing.send(SignalingMessage::Register {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Sender,
        id: config.id.clone(),
        name: config.name.clone(),
        token: config.token.clone(),
    })?;

    let mut deadline = Instant::now() + IDLE_TIMEOUT;
    loop {
        let message = tokio::select! {
            Some(message) = outgoing_rx.recv() => {
                let text = serde_json::to_string(&message)?;
                timeout(SEND_TIMEOUT, writer.send(Message::text(text)))
                    .await
                    .context("送信がタイムアウトしました")??;
                continue;
            }
            received = timeout_at(deadline, reader.next()) => {
                received.context("サーバーからの応答が途絶えました")?
            }
        };
        deadline = Instant::now() + IDLE_TIMEOUT;

        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_))) | None => bail!("切断されました"),
            Some(Ok(_)) => continue, // Ping への応答は tungstenite が行う
            Some(Err(e)) => return Err(e.into()),
        };
        let message = match serde_json::from_str(&text) {
            Ok(message) => message,
            Err(e) => {
                tracing::warn!("signaling: 解釈できないメッセージ: {e}");
                continue;
            }
        };

        match message {
            SignalingMessage::Registered { id } => {
                tracing::info!("signaling: 登録しました ({id})");
                *backoff = MIN_BACKOFF;
                update::confirm();
            }
            SignalingMessage::ConnectRequest {
                session_id: Some(session_id),
                ..
            } => {
                sessions.retain(|_, inputs| !inputs.is_closed());
                let (inputs, inputs_rx) = mpsc::unbounded_channel();
                sessions.insert(session_id.clone(), inputs);
                tokio::spawn(session::run(session_id, outgoing.clone(), inputs_rx));
            }
            SignalingMessage::Answer { session_id, sdp } => {
                forward(&sessions, &session_id, SessionInput::Answer(sdp));
            }
            SignalingMessage::IceCandidate {
                session_id,
                candidate,
            } => forward(&sessions, &session_id, SessionInput::Candidate(candidate)),
            SignalingMessage::SessionClosed { session_id, .. } => {
                forward(&sessions, &session_id, SessionInput::Closed);
            }
            SignalingMessage::Error { code, message, .. } => {
                tracing::warn!("signaling: {code:?}: {message}");
            }
            other => tracing::warn!("signaling: 想定外のメッセージ: {other:?}"),
        }
    }
}

fn forward(
    sessions: &HashMap<String, mpsc::UnboundedSender<SessionInput>>,
    session_id: &str,
    input: SessionInput,
) {
    // 終了済みのセッション宛ては捨ててよい。
    if let Some(inputs) = sessions.get(session_id) {
        let _ = inputs.send(input);
    }
}
