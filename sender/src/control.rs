//! 制御用 DataChannel。
//!
//! 今は現在の状態を返すだけで、`set-config` は適用しない（Sprint 4 で実装する）。

use std::sync::Arc;

use anyhow::Result;
use remote_view_protocol::{Codec, ControlMessage, MonitorInfo, AUDIO_OFF};
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use windows_capture::monitor::Monitor;

use crate::video::VideoSettings;

/// チャネルが閉じられたら終わる。receiver が視聴を終えた合図でもある。
pub async fn run(channel: Arc<dyn DataChannel>, settings: VideoSettings) -> Result<()> {
    while let Some(event) = channel.poll().await {
        match event {
            DataChannelEvent::OnOpen => {
                tracing::info!("control: 開通しました");
                send(&*channel, &monitor_list()?).await?;
                let devices = ControlMessage::AudioDeviceList {
                    outputs: vec![],
                    inputs: vec![],
                };
                send(&*channel, &devices).await?;
                send(&*channel, &config_state(&settings, None, None)?).await?;
            }
            DataChannelEvent::OnMessage(message) => match serde_json::from_slice(&message.data) {
                Ok(ControlMessage::SetConfig { request_id, .. }) => {
                    let error = Some("設定変更は未実装です".to_owned());
                    send(
                        &*channel,
                        &config_state(&settings, Some(request_id), error)?,
                    )
                    .await?;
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

fn monitor_list() -> Result<ControlMessage> {
    let primary = Monitor::primary()?;
    let monitors = Monitor::enumerate()?
        .into_iter()
        .map(|monitor| {
            Ok(MonitorInfo {
                id: monitor.device_name()?,
                name: monitor.name().or_else(|_| monitor.device_name())?,
                width: monitor.width()?,
                height: monitor.height()?,
                primary: monitor == primary,
            })
        })
        .collect::<Result<_>>()?;
    Ok(ControlMessage::MonitorList { monitors })
}

fn config_state(
    settings: &VideoSettings,
    request_id: Option<String>,
    error: Option<String>,
) -> Result<ControlMessage> {
    Ok(ControlMessage::ConfigState {
        request_id,
        monitor: settings.monitor.device_name()?,
        width: settings.monitor.width()?,
        height: settings.monitor.height()?,
        fps: settings.fps,
        bitrate: settings.bitrate,
        codec: Codec::H264,
        system_audio: AUDIO_OFF.to_owned(),
        mic: AUDIO_OFF.to_owned(),
        error,
    })
}
