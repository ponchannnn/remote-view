//! 制御用 DataChannel。設定の変更を受け付け、現在の状態を知らせる。

use std::{ops::RangeInclusive, sync::Arc, time::Duration};

use anyhow::Result;
use remote_view_protocol::{
    AudioDevice, Codec, ControlMessage, MonitorInfo, AUDIO_DEFAULT, AUDIO_OFF,
};
use tokio::{
    sync::watch,
    time::{interval, timeout, MissedTickBehavior},
};
use webrtc::data_channel::{DataChannel, DataChannelEvent};

use crate::{
    audio, monitors,
    video::{VideoControl, VideoSettings},
};

const FPS_RANGE: RangeInclusive<u32> = 1..=240;
const BITRATE_RANGE: RangeInclusive<u32> = 100_000..=100_000_000;
const MIN_SIZE: u32 = 128;
const APPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// モニタと音声デバイスの抜き差しを調べる間隔。
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(3);

/// 音声ソースの選択（`off`、`default`、デバイスの ID）。
pub struct AudioSelection {
    pub system: watch::Sender<String>,
    pub mic: watch::Sender<String>,
}

#[derive(Default, PartialEq)]
struct Devices {
    monitors: Vec<MonitorInfo>,
    audio_outputs: Vec<AudioDevice>,
    audio_inputs: Vec<AudioDevice>,
}

impl Devices {
    async fn load() -> Result<Self> {
        tokio::task::spawn_blocking(|| {
            let (audio_outputs, audio_inputs) = audio::devices()?;
            Ok(Self {
                monitors: monitors::list()?,
                audio_outputs,
                audio_inputs,
            })
        })
        .await?
    }
}

/// `set-config` の内容。None は変更なし。
struct Change {
    monitor: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    bitrate: Option<u32>,
    codec: Option<Codec>,
    system_audio: Option<String>,
    mic: Option<String>,
}

/// チャネルが閉じられたら終わる。receiver が視聴を終えた合図でもある。
pub async fn run(
    channel: Arc<dyn DataChannel>,
    video: VideoControl,
    audio: AudioSelection,
) -> Result<()> {
    let mut control = Control {
        channel,
        video_state: video.subscribe(),
        video,
        audio,
        devices: Devices::default(),
    };
    let mut device_check = interval(DEVICE_CHECK_INTERVAL);
    device_check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut is_open = false;

    loop {
        tokio::select! {
            event = control.channel.poll() => match event {
                Some(DataChannelEvent::OnOpen) => {
                    tracing::info!("control: 開通しました");
                    is_open = true;
                    control.send_devices_if_changed().await?;
                    control.send_state(None, None).await?;
                    device_check.reset();
                }
                Some(DataChannelEvent::OnMessage(message)) => {
                    control.receive(&message.data).await?;
                }
                Some(DataChannelEvent::OnClose) | None => return Ok(()),
                Some(_) => {}
            },
            // モニタの解像度の変化など、要求によらない変化も知らせる。
            Ok(()) = control.video_state.changed(), if is_open => {
                control.send_state(None, None).await?;
            }
            _ = device_check.tick(), if is_open => control.send_devices_if_changed().await?,
        }
    }
}

struct Control {
    channel: Arc<dyn DataChannel>,
    video: VideoControl,
    video_state: watch::Receiver<crate::video::VideoState>,
    audio: AudioSelection,
    devices: Devices,
}

impl Control {
    async fn receive(&mut self, data: &[u8]) -> Result<()> {
        let message = match serde_json::from_slice(data) {
            Ok(message) => message,
            Err(e) => {
                tracing::warn!("control: 解釈できないメッセージ: {e}");
                return Ok(());
            }
        };
        let ControlMessage::SetConfig {
            request_id,
            monitor,
            width,
            height,
            fps,
            bitrate,
            codec,
            system_audio,
            mic,
        } = message
        else {
            tracing::warn!("control: 想定外のメッセージ: {message:?}");
            return Ok(());
        };
        let change = Change {
            monitor,
            width,
            height,
            fps,
            bitrate,
            codec,
            system_audio,
            mic,
        };
        self.send_devices_if_changed().await?;
        let error = self.apply(change).await.err();
        if let Some(error) = &error {
            tracing::warn!("control: 設定を適用できません: {error}");
        }
        self.send_state(Some(request_id), error).await
    }

    /// すべて確認してから適用する。失敗したら何も変わらない。
    async fn apply(&self, change: Change) -> Result<(), String> {
        let current = self.video.settings();
        let new = update_video(&current, &change, &self.devices.monitors)?;
        check_audio(change.system_audio.as_deref(), &self.devices.audio_outputs)?;
        check_audio(change.mic.as_deref(), &self.devices.audio_inputs)?;

        if new != current {
            timeout(APPLY_TIMEOUT, self.video.apply(new))
                .await
                .map_err(|_| "適用がタイムアウトしました")??;
        }
        select_audio(&self.audio.system, change.system_audio);
        select_audio(&self.audio.mic, change.mic);
        Ok(())
    }

    async fn send_devices_if_changed(&mut self) -> Result<()> {
        // 一覧を取れないだけなら視聴は続け、次の機会に取り直す。
        let devices = match Devices::load().await {
            Ok(devices) => devices,
            Err(e) => {
                tracing::warn!("control: デバイスの一覧を取得できません: {e:#}");
                return Ok(());
            }
        };
        if devices == self.devices {
            return Ok(());
        }
        self.send(&ControlMessage::MonitorList {
            monitors: devices.monitors.clone(),
        })
        .await?;
        self.send(&ControlMessage::AudioDeviceList {
            outputs: devices.audio_outputs.clone(),
            inputs: devices.audio_inputs.clone(),
        })
        .await?;
        self.devices = devices;
        Ok(())
    }

    async fn send_state(
        &mut self,
        request_id: Option<String>,
        error: Option<String>,
    ) -> Result<()> {
        let video = self.video_state.borrow_and_update().clone();
        let message = ControlMessage::ConfigState {
            request_id,
            monitor: video.monitor,
            width: video.size.0,
            height: video.size.1,
            fps: video.fps,
            bitrate: video.bitrate,
            codec: video.codec,
            system_audio: self.audio.system.borrow().clone(),
            mic: self.audio.mic.borrow().clone(),
            error,
        };
        self.send(&message).await
    }

    async fn send(&self, message: &ControlMessage) -> Result<()> {
        let text = serde_json::to_string(message)?;
        self.channel.send_text(&text).await?;
        Ok(())
    }
}

fn update_video(
    current: &VideoSettings,
    change: &Change,
    monitors: &[MonitorInfo],
) -> Result<VideoSettings, String> {
    let mut new = current.clone();
    if let Some(id) = &change.monitor {
        if *id != new.monitor {
            new.monitor = id.clone();
            // 前のモニタに合わせた解像度は引き継がない。
            new.size = None;
        }
    }
    let monitor = monitors
        .iter()
        .find(|monitor| monitor.id == new.monitor)
        .ok_or("モニタがありません")?;

    match (change.width, change.height) {
        (None, None) => {}
        (Some(width), Some(height)) => {
            let native = (monitor.width, monitor.height);
            if (width, height) == native {
                new.size = None;
            } else if width % 2 != 0 || height % 2 != 0 {
                return Err("解像度は偶数で指定してください".to_owned());
            } else if width < MIN_SIZE || height < MIN_SIZE || width > native.0 || height > native.1
            {
                return Err("解像度が範囲外です".to_owned());
            } else {
                new.size = Some((width, height));
            }
        }
        _ => return Err("width と height は両方指定してください".to_owned()),
    }
    if let Some(fps) = change.fps {
        if !FPS_RANGE.contains(&fps) {
            return Err("fps が範囲外です".to_owned());
        }
        new.fps = fps;
    }
    if let Some(bitrate) = change.bitrate {
        if !BITRATE_RANGE.contains(&bitrate) {
            return Err("ビットレートが範囲外です".to_owned());
        }
        new.bitrate = bitrate;
    }
    if let Some(codec) = change.codec {
        new.codec = codec;
    }
    Ok(new)
}

fn check_audio(selected: Option<&str>, devices: &[AudioDevice]) -> Result<(), String> {
    match selected {
        None | Some(AUDIO_OFF | AUDIO_DEFAULT) => Ok(()),
        Some(id) if devices.iter().any(|device| device.id == id) => Ok(()),
        Some(_) => Err("音声デバイスがありません".to_owned()),
    }
}

fn select_audio(target: &watch::Sender<String>, selected: Option<String>) {
    if let Some(selected) = selected {
        target.send_if_modified(|current| {
            let modified = *current != selected;
            *current = selected;
            modified
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Change = Change {
        monitor: None,
        width: None,
        height: None,
        fps: None,
        bitrate: None,
        codec: None,
        system_audio: None,
        mic: None,
    };

    fn update(change: Change) -> Result<VideoSettings, String> {
        let monitor = |id: &str, width, height| MonitorInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            width,
            height,
            primary: id == "a",
        };
        let monitors = [monitor("a", 1920, 1080), monitor("b", 2560, 1440)];
        update_video(&current(), &change, &monitors)
    }

    fn current() -> VideoSettings {
        VideoSettings {
            monitor: "a".to_owned(),
            size: Some((1280, 720)),
            fps: 60,
            bitrate: 12_000_000,
            codec: Codec::H264,
        }
    }

    #[test]
    fn omitted_fields_are_kept() {
        assert_eq!(update(NONE).unwrap(), current());
        let new = update(Change {
            bitrate: Some(5_000_000),
            ..NONE
        });
        assert_eq!(
            new.unwrap(),
            VideoSettings {
                bitrate: 5_000_000,
                ..current()
            }
        );
    }

    #[test]
    fn switching_monitor_resets_size() {
        let switch = |width, height| {
            update(Change {
                monitor: Some("b".to_owned()),
                width,
                height,
                ..NONE
            })
            .unwrap()
            .size
        };
        assert_eq!(switch(None, None), None);
        assert_eq!(switch(Some(2560), Some(1440)), None);
        assert_eq!(switch(Some(1920), Some(1080)), Some((1920, 1080)));
    }

    #[test]
    fn invalid_changes_are_rejected() {
        let size = |width, height| Change {
            width,
            height,
            ..NONE
        };
        for change in [
            size(Some(1280), None),
            size(Some(1281), Some(720)),
            size(Some(2560), Some(1440)),
            size(Some(64), Some(64)),
            Change {
                monitor: Some("c".to_owned()),
                ..NONE
            },
            Change {
                fps: Some(0),
                ..NONE
            },
            Change {
                bitrate: Some(1),
                ..NONE
            },
        ] {
            assert!(update(change).is_err());
        }
    }
}
