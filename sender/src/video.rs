//! 画面キャプチャとエンコード。
//!
//! キャプチャ側は届いたフレームを GPU 上でコピーするだけ。専用スレッドが目標 fps に合わせて
//! 最新のフレームを取り出し、エンコードする。

use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use anyhow::{anyhow, ensure, Context as _, Result};
use bytes::Bytes;
use tokio::sync::mpsc;
use windows::{
    core::Interface,
    Win32::Graphics::Direct3D11::{
        ID3D11Device, ID3D11Multithread, ID3D11Texture2D, D3D11_TEXTURE2D_DESC,
    },
};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

use crate::encoder::{EncoderSettings, VideoEncoder};

/// 画面が変化しなくてもこの間隔で送る。最後の変化のパケットが失われても、
/// 次のパケットで receiver が欠落に気づき、再送を要求できる。
const IDLE_INTERVAL: Duration = Duration::from_millis(200);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(1);
const RETRY_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct VideoSettings {
    pub monitor: Monitor,
    pub fps: u32,
    /// bps
    pub bitrate: u32,
}

pub struct EncodedFrame {
    pub data: Bytes,
    pub captured_at: Instant,
}

/// キャプチャ、エンコード、セッションの3者で共有する状態。
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    latest: Option<Captured>,
    /// `latest` がまだエンコードされていない。
    fresh: bool,
    keyframe_requested: bool,
    stopped: bool,
}

#[derive(Clone)]
struct Captured {
    texture: ID3D11Texture2D,
    device: ID3D11Device,
    width: u32,
    height: u32,
    at: Instant,
}

/// 配信の操作。複製して各所から使える。
#[derive(Clone, Default)]
pub struct VideoControl(Arc<Shared>);

impl VideoControl {
    pub fn request_keyframe(&self) {
        self.update(|state| state.keyframe_requested = true);
    }

    pub fn stop(&self) {
        self.update(|state| state.stopped = true);
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.0.state.lock().unwrap());
        self.0.changed.notify_one();
    }
}

/// 専用スレッドで配信を始める。止まると `frames` が閉じる。
pub fn start(
    settings: VideoSettings,
    control: VideoControl,
    frames: mpsc::Sender<EncodedFrame>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("video".to_owned())
        .spawn(move || {
            run(&settings, &control, &frames);
        })?;
    Ok(())
}

/// 停止されるまで配信を続ける。キャプチャが失敗したら作り直す。
fn run(settings: &VideoSettings, control: &VideoControl, frames: &mpsc::Sender<EncodedFrame>) {
    while let Err(e) = capture_and_encode(settings, control, frames) {
        tracing::warn!("video: {e:#}。やり直します");
        let mut state = control.0.state.lock().unwrap();
        state.latest = None;
        let (state, _) = control
            .0
            .changed
            .wait_timeout_while(state, RETRY_INTERVAL, |state| !state.stopped)
            .unwrap();
        if state.stopped {
            break;
        }
    }
}

/// 停止されたら Ok で戻る。
fn capture_and_encode(
    settings: &VideoSettings,
    control: &VideoControl,
    frames: &mpsc::Sender<EncodedFrame>,
) -> Result<()> {
    let interval = Duration::from_secs(1) / settings.fps;
    let capture = CaptureHandler::start_free_threaded(Settings::new(
        settings.monitor,
        CursorCaptureSettings::WithCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        // 間引きはエンコード側で行う。ここで目標 fps ぴったりにすると、リフレッシュレートと
        // 割り切れないときに fps が落ちるため、余裕を持たせる。
        MinimumUpdateIntervalSettings::Custom(interval / 2),
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        control.clone(),
    ))
    .map_err(|e| anyhow!("画面キャプチャを開始できません: {e}"))?;

    let is_capturing = || !capture.is_finished();
    let result = encode_loop(settings, interval, control, frames, is_capturing);
    if let Err(e) = capture.stop() {
        tracing::warn!("video: キャプチャの停止: {e}");
    }
    result
}

fn encode_loop(
    settings: &VideoSettings,
    interval: Duration,
    control: &VideoControl,
    frames: &mpsc::Sender<EncodedFrame>,
    is_capturing: impl Fn() -> bool,
) -> Result<()> {
    let started_at = Instant::now();
    let mut encoder: Option<(EncoderSettings, VideoEncoder)> = None;
    let mut next_frame_at = started_at;

    while let Some((captured, fresh, mut keyframe)) = wait_for_frame(control, next_frame_at)? {
        ensure!(is_capturing(), "画面キャプチャが止まりました");
        let now = Instant::now();
        next_frame_at = (next_frame_at + interval).max(now);

        let encoder_settings = EncoderSettings {
            width: captured.width,
            height: captured.height,
            fps: settings.fps,
            bitrate: settings.bitrate,
        };
        // 初回と、画面の解像度が変わったときに作り直す。
        if !matches!(&encoder, Some((current, _)) if *current == encoder_settings) {
            drop(encoder.take());
            let new = VideoEncoder::new(&captured.device, encoder_settings)?;
            tracing::info!(
                "video: {}x{} {}fps で配信します",
                captured.width,
                captured.height,
                settings.fps
            );
            encoder = Some((encoder_settings, new));
            keyframe = true;
        }
        let (_, encoder) = encoder.as_mut().expect("just created");

        let captured_at = if fresh { captured.at } else { now };
        let data = encoder.encode(&captured.texture, now - started_at, keyframe)?;
        match frames.try_send(EncodedFrame { data, captured_at }) {
            Ok(()) => {}
            // 送信が追いつかない。溜めると遅延になるので捨て、キーフレームから再開する。
            Err(mpsc::error::TrySendError::Full(_)) => control.request_keyframe(),
            Err(mpsc::error::TrySendError::Closed(_)) => break,
        }
    }
    Ok(())
}

/// 次にエンコードするフレームを待つ。停止されたら None。
fn wait_for_frame(
    control: &VideoControl,
    not_before: Instant,
) -> Result<Option<(Captured, bool, bool)>> {
    let Shared { state, changed } = &*control.0;
    let started_at = Instant::now();
    let mut state = state.lock().unwrap();
    loop {
        if state.stopped {
            return Ok(None);
        }
        let now = Instant::now();
        let wake_at = match &state.latest {
            Some(_) if state.fresh || state.keyframe_requested => not_before,
            Some(_) => started_at + IDLE_INTERVAL,
            None => started_at + FIRST_FRAME_TIMEOUT,
        };
        if wake_at <= now {
            // 画面が静止していると次のフレームも来ないので、待ち続けても回復しない。
            let captured = state.latest.clone().context("最初のフレームが届きません")?;
            let fresh = std::mem::take(&mut state.fresh);
            let keyframe = std::mem::take(&mut state.keyframe_requested);
            return Ok(Some((captured, fresh, keyframe)));
        }
        state = changed.wait_timeout(state, wake_at - now).unwrap().0;
    }
}

struct CaptureHandler {
    device: ID3D11Device,
    control: VideoControl,
}

impl GraphicsCaptureApiHandler for CaptureHandler {
    type Flags = VideoControl;
    type Error = anyhow::Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self> {
        // キャプチャとエンコードの2スレッドから同じデバイスを使う。
        let multithread: ID3D11Multithread = ctx.device_context.cast()?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
        Ok(Self {
            device: ctx.device,
            control: ctx.flags,
        })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<()> {
        let at = Instant::now();
        let (width, height) = (frame.width(), frame.height());
        let mut state = self.control.0.state.lock().unwrap();

        let texture = match &state.latest {
            Some(latest) if (latest.width, latest.height) == (width, height) => {
                latest.texture.clone()
            }
            _ => create_texture(&self.device, frame.desc())?,
        };
        unsafe {
            frame
                .device_context()
                .CopyResource(&texture, frame.as_raw_texture());
        }
        state.latest = Some(Captured {
            texture,
            device: self.device.clone(),
            width,
            height,
            at,
        });
        state.fresh = true;
        drop(state);
        self.control.0.changed.notify_one();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        tracing::warn!("video: キャプチャ対象のモニタがなくなりました");
        self.control.stop();
        Ok(())
    }
}

fn create_texture(device: &ID3D11Device, source: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    // 共有用のフラグなどは引き継がない。
    let desc = D3D11_TEXTURE2D_DESC {
        MiscFlags: 0,
        CPUAccessFlags: 0,
        ..*source
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.context("CreateTexture2D")
}
