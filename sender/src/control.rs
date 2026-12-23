//! 制御用 DataChannel。
//!
//! 今は現在の状態を返すだけで、`set-config` は適用しない（Sprint 4 で実装する）。

use std::sync::Arc;

use anyhow::Result;
use remote_view_protocol::{
    AudioDevice, Codec, ControlMessage, MonitorInfo, AUDIO_DEFAULT, AUDIO_OFF,
};
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use windows_capture::monitor::Monitor;

use crate::{audio, video::VideoSettings};

/// チャネルが閉じられたら終わる。receiver が視聴を終えた合図でもある。
pub async fn run(channel: Arc<dyn DataChannel>, settings: VideoSettings) -> Result<()> {
    let (outputs, inputs) = tokio::task::spawn_blocking(audio::devices).await??;
    let selected = |devices: &[AudioDevice]| match devices {
        [] => AUDIO_OFF.to_owned(),
        _ => AUDIO_DEFAULT.to_owned(),
    };
    let state = CurrentState {
        settings,
        system_audio: selected(&outputs),
        mic: selected(&inputs),
    };

    while let Some(event) = channel.poll().await {
        match event {
            DataChannelEvent::OnOpen => {
                tracing::info!("control: 開通しました");
                send(&*channel, &monitor_list()?).await?;
                let devices = ControlMessage::AudioDeviceList {
                    outputs: outputs.clone(),
                    inputs: inputs.clone(),
                };
                send(&*channel, &devices).await?;
                send(&*channel, &state.message(None, None)?).await?;
            }
            DataChannelEvent::OnMessage(message) => match serde_json::from_slice(&message.data) {
                Ok(ControlMessage::SetConfig { request_id, .. }) => {
                    let error = Some("設定変更は未実装です".to_owned());
                    send(&*channel, &state.message(Some(request_id), error)?).await?;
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

struct CurrentState {
    settings: VideoSettings,
    system_audio: String,
    mic: String,
}

impl CurrentState {
    fn message(&self, request_id: Option<String>, error: Option<String>) -> Result<ControlMessage> {
        let settings = &self.settings;
        Ok(ControlMessage::ConfigState {
            request_id,
            monitor: settings.monitor.device_name()?,
            width: settings.monitor.width()?,
            height: settings.monitor.height()?,
            fps: settings.fps,
            bitrate: settings.bitrate,
            codec: Codec::H264,
            system_audio: self.system_audio.clone(),
            mic: self.mic.clone(),
            error,
        })
    }
}
