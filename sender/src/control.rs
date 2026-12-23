//! 制御用 DataChannel。
//!
//! 今はテスト映像の状態を返すだけで、`set-config` は適用しない（Sprint 4 で実装する）。

use std::sync::Arc;

use anyhow::Result;
use remote_view_protocol::{Codec, ControlMessage, MonitorInfo, AUDIO_OFF};
use webrtc::data_channel::{DataChannel, DataChannelEvent};

use crate::test_pattern::{BITRATE, FPS, HEIGHT, WIDTH};

const MONITOR_ID: &str = "test-pattern";

/// チャネルが閉じられたら終わる。receiver が視聴を終えた合図でもある。
pub async fn run(channel: Arc<dyn DataChannel>) -> Result<()> {
    while let Some(event) = channel.poll().await {
        match event {
            DataChannelEvent::OnOpen => {
                tracing::info!("control: 開通しました");
                send(&*channel, &monitor_list()).await?;
                let devices = ControlMessage::AudioDeviceList {
                    outputs: vec![],
                    inputs: vec![],
                };
                send(&*channel, &devices).await?;
                send(&*channel, &config_state(None, None)).await?;
            }
            DataChannelEvent::OnMessage(message) => match serde_json::from_slice(&message.data) {
                Ok(ControlMessage::SetConfig { request_id, .. }) => {
                    let error = Some("設定変更は未実装です".to_owned());
                    send(&*channel, &config_state(Some(request_id), error)).await?;
                }
                Ok(other) => tracing::warn!("control: 想定外のメッセージ: {other:?}"),
                Err(e) => tracing::warn!("control: 解釈できないメッセージ: {e}"),
            },
            DataChannelEvent::OnClose => break,
            _ => {}
        }
    }
    Ok(())
}

async fn send(channel: &dyn DataChannel, message: &ControlMessage) -> Result<()> {
    channel.send_text(&serde_json::to_string(message)?).await?;
    Ok(())
}

fn monitor_list() -> ControlMessage {
    ControlMessage::MonitorList {
        monitors: vec![MonitorInfo {
            id: MONITOR_ID.to_owned(),
            name: "テスト映像".to_owned(),
            width: WIDTH,
            height: HEIGHT,
            primary: true,
        }],
    }
}

fn config_state(request_id: Option<String>, error: Option<String>) -> ControlMessage {
    ControlMessage::ConfigState {
        request_id,
        monitor: MONITOR_ID.to_owned(),
        width: WIDTH,
        height: HEIGHT,
        fps: FPS,
        bitrate: BITRATE,
        codec: Codec::H264,
        system_audio: AUDIO_OFF.to_owned(),
        mic: AUDIO_OFF.to_owned(),
        error,
    }
}
