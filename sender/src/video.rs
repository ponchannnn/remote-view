//! 画面キャプチャとエンコード。
//!
//! キャプチャ側は届いたフレームを GPU 上でコピーするだけ。専用スレッドが目標 fps に合わせて
//! 最新のフレームを取り出し、エンコードする。

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context as _, Result};
use bytes::Bytes;
use remote_view_protocol::Codec;
use tokio::sync::{mpsc, oneshot, watch};
use windows::{
    core::Interface,
    Win32::Graphics::{
        Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D, D3D11_USAGE_DEFAULT},
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
    Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    },
};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

use crate::{
    converter::{create_texture, Size},
    encoder::{EncoderSettings, VideoEncoder},
    monitors,
};

/// 画面が変化しなくてもこの間隔で送る。最後の変化のパケットが失われても、
/// 次のパケットで receiver が欠落に気づき、再送を要求できる。
const IDLE_INTERVAL: Duration = Duration::from_millis(200);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(1);
const RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// 希望する設定。
#[derive(Clone, Debug, PartialEq)]
pub struct VideoSettings {
    /// モニタの ID（`monitors::list` のもの）。
    pub monitor: String,
    /// None ならモニタと同じ大きさ（途中で変わっても追従する）。
    pub size: Option<Size>,
    pub fps: u32,
    /// bps
    pub bitrate: u32,
    pub codec: Codec,
}

/// 実際に配信している内容。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoState {
    pub monitor: String,
    pub size: Size,
    pub fps: u32,
    pub bitrate: u32,
    pub codec: Codec,
}

pub struct EncodedFrame {
    pub data: Bytes,
    pub codec: Codec,
    pub captured_at: Instant,
}

/// キャプチャ、エンコード、セッションで共有する状態。
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    published: watch::Sender<VideoState>,
    /// 回線の空きから決まる、映像に使える量（bps）。
    available_bitrate: AtomicU32,
}

struct State {
    settings: VideoSettings,
    /// 最後に配信できた設定。新しい設定を適用できなければここへ戻す。
    working: Option<VideoSettings>,
    /// 設定変更の結果を待っている人。
    waiting: Option<oneshot::Sender<std::result::Result<(), String>>>,
    latest: Option<Captured>,
    /// `latest` か `settings` が、まだ配信に反映されていない。
    dirty: bool,
    keyframe_requested: bool,
    stopped: bool,
}

#[derive(Clone)]
struct Captured {
    texture: ID3D11Texture2D,
    device: ID3D11Device,
    size: Size,
    at: Instant,
}

/// 配信の操作。複製して各所から使える。
#[derive(Clone)]
pub struct VideoControl(Arc<Shared>);

impl VideoControl {
    pub fn new(settings: VideoSettings, state: VideoState) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::new(State {
                settings,
                working: None,
                waiting: None,
                latest: None,
                dirty: false,
                keyframe_requested: false,
                stopped: false,
            }),
            changed: Condvar::new(),
            published: watch::Sender::new(state),
            available_bitrate: AtomicU32::new(u32::MAX),
        }))
    }

    pub fn request_keyframe(&self) {
        self.update(|state| state.keyframe_requested = true);
    }

    /// 回線の空きに合わせて、設定されたビットレートより下げる。
    pub fn set_available_bitrate(&self, bitrate: u32) {
        self.0.available_bitrate.store(bitrate, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.update(|state| state.stopped = true);
    }

    pub fn settings(&self) -> VideoSettings {
        self.0.state.lock().unwrap().settings.clone()
    }

    /// 実際の配信内容の変化を購読する。
    pub fn subscribe(&self) -> watch::Receiver<VideoState> {
        self.0.published.subscribe()
    }

    /// 設定を変え、新しい設定で配信できるまで待つ。失敗したら元の設定に戻る。
    pub async fn apply(&self, settings: VideoSettings) -> std::result::Result<(), String> {
        let (result_tx, result) = oneshot::channel();
        self.update(|state| {
            state.settings = settings;
            state.waiting = Some(result_tx);
            state.dirty = true;
        });
        result
            .await
            .unwrap_or_else(|_| Err("中断されました".to_owned()))
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let result = change(&mut self.0.state.lock().unwrap());
        self.0.changed.notify_one();
        result
    }

    /// `settings` での配信に成功した。
    fn confirm(&self, settings: &VideoSettings, published: VideoState) {
        self.0.published.send_if_modified(|current| {
            let modified = *current != published;
            *current = published;
            modified
        });
        self.update(|state| {
            state.working = Some(settings.clone());
            if state.settings == *settings {
                if let Some(waiting) = state.waiting.take() {
                    let _ = waiting.send(Ok(()));
                }
            }
        });
    }

    /// `settings` での配信に失敗した。次に試す設定を決める。
    fn fall_back(&self, settings: &VideoSettings, error: &str) {
        self.update(|state| {
            if state.settings != *settings {
                return; // 既に別の設定へ変更されている。
            }
            if let Some(waiting) = state.waiting.take() {
                let _ = waiting.send(Err(error.to_owned()));
            }
            match state.working.take() {
                Some(working) if working != *settings => state.settings = working,
                // 今まで動いていた設定で失敗した。モニタが外されていれば、メインのモニタに移る。
                _ if monitors::find(&settings.monitor).is_err() => {
                    if let Ok(primary) = monitors::primary_id() {
                        state.settings.monitor = primary;
                        state.settings.size = None;
                    }
                }
                _ => {}
            }
        });
    }
}

/// 専用スレッドで配信を始める。止まると `frames` が閉じる。
pub fn start(control: VideoControl, frames: mpsc::Sender<EncodedFrame>) -> Result<()> {
    std::thread::Builder::new()
        .name("video".to_owned())
        .spawn(move || {
            keep_display_on();
            run(&control, &frames);
        })?;
    Ok(())
}

/// 視聴中は手元の操作がなく、放っておくと画面が消えて映像も止まるため、スリープと消灯を防ぐ。
/// 効果は呼び出したスレッドが終わるまで続く。
fn keep_display_on() {
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
}

/// 停止されるまで配信を続ける。キャプチャが失敗したら作り直す。
fn run(control: &VideoControl, frames: &mpsc::Sender<EncodedFrame>) {
    loop {
        let settings = control.update(|state| {
            state.latest = None;
            state.settings.clone()
        });
        match capture_and_encode(&settings, control, frames) {
            Ok(Exit::Stopped) => return,
            Ok(Exit::CaptureSettingsChanged) => {}
            Err((settings, e)) => {
                let error = format!("{e:#}");
                tracing::warn!("video: {error}。やり直します");
                control.fall_back(&settings, &error);
                let state = control.0.state.lock().unwrap();
                let (state, _) = control
                    .0
                    .changed
                    .wait_timeout_while(state, RETRY_INTERVAL, |state| !state.stopped)
                    .unwrap();
                if state.stopped {
                    return;
                }
            }
        }
    }
}

enum Exit {
    Stopped,
    /// モニタか fps が変わり、キャプチャの作り直しが必要。
    CaptureSettingsChanged,
}

/// エラーには、そのとき試していた設定を付ける。
type CaptureResult = std::result::Result<Exit, (VideoSettings, anyhow::Error)>;

fn capture_and_encode(
    settings: &VideoSettings,
    control: &VideoControl,
    frames: &mpsc::Sender<EncodedFrame>,
) -> CaptureResult {
    let interval = Duration::from_secs(1) / settings.fps;
    let start = |monitor| {
        CaptureHandler::start_free_threaded(Settings::new(
            monitor,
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
        .map_err(|e| anyhow!("画面キャプチャを開始できません: {e}"))
    };
    let capture = monitors::find(&settings.monitor)
        .and_then(start)
        .map_err(|e| (settings.clone(), e))?;

    let is_capturing = || !capture.is_finished();
    let result = encode_loop(settings, interval, control, frames, is_capturing);
    if let Err(e) = capture.stop() {
        tracing::warn!("video: キャプチャの停止: {e}");
    }
    result
}

const RAISE_INTERVAL: Duration = Duration::from_secs(4);
/// 下げ終わるまでの超過は、フレームを間引いて抑える（`Backlog`）。
const LOWER_INTERVAL: Duration = Duration::from_millis(700);

/// エンコーダに設定したビットレート。変えるたびに大きなキーフレームが出るので、回数を抑える。
#[derive(Clone, Copy)]
struct AppliedRate {
    bitrate: u32,
    at: Instant,
}

impl AppliedRate {
    fn new(bitrate: u32, at: Instant) -> Self {
        Self { bitrate, at }
    }

    /// 大きく下げるときだけは待たない。小さな差は無視する。
    fn should_change(self, bitrate: u32, now: Instant) -> bool {
        let ratio = f64::from(bitrate) / f64::from(self.bitrate);
        let elapsed = now.saturating_duration_since(self.at);
        ratio < 0.6
            || (ratio < 0.92 && elapsed >= LOWER_INTERVAL)
            || (ratio > 1.05 && elapsed >= RAISE_INTERVAL)
    }
}

/// 送れる量を超えて符号化したぶん。最低の画質でも目標まで縮まないことがあり、そのまま送ると
/// 送信待ちが溜まって遅延になる。
struct Backlog {
    bits: f64,
    at: Instant,
}

impl Backlog {
    /// これだけの時間で送れる量までは溜めてよい。
    const ALLOWED: f64 = 0.1;
    /// 目標ちょうどで送り続けているときに、揺らぎで間引かないための余裕。
    const MARGIN: f64 = 1.2;

    fn new(at: Instant) -> Self {
        Self { bits: 0.0, at }
    }

    /// 符号化した量を加え、次のフレームまで空けるべき時間を返す。
    fn add(&mut self, bytes: usize, bitrate: u32, now: Instant) -> Duration {
        let rate = f64::from(bitrate) * Self::MARGIN;
        let sent = rate * now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.bits = (self.bits - sent).max(0.0) + (bytes * 8) as f64;
        Duration::from_secs_f64((self.bits / rate - Self::ALLOWED).clamp(0.0, 1.0))
    }
}

fn encode_loop(
    capture_settings: &VideoSettings,
    interval: Duration,
    control: &VideoControl,
    frames: &mpsc::Sender<EncodedFrame>,
    is_capturing: impl Fn() -> bool,
) -> CaptureResult {
    let started_at = Instant::now();
    let mut encoder: Option<(EncoderSettings, VideoEncoder)> = None;
    let mut rate = AppliedRate::new(0, started_at);
    let mut backlog = Backlog::new(started_at);
    let mut confirmed = None;
    let mut next_frame_at = started_at;

    loop {
        let next =
            wait_for_frame(control, next_frame_at).map_err(|e| (capture_settings.clone(), e))?;
        let Some(next) = next else {
            return Ok(Exit::Stopped);
        };
        let settings = next.settings;
        if (&settings.monitor, settings.fps) != (&capture_settings.monitor, capture_settings.fps) {
            return Ok(Exit::CaptureSettingsChanged);
        }
        if !is_capturing() {
            return Err((settings, anyhow!("画面キャプチャが止まりました")));
        }
        let now = Instant::now();
        next_frame_at = (next_frame_at + interval).max(now);

        let captured = next.captured;
        let encoder_settings = EncoderSettings {
            codec: settings.codec,
            source: captured.size,
            output: settings.size.unwrap_or(even(captured.size)),
            fps: settings.fps,
        };
        let available = control.0.available_bitrate.load(Ordering::Relaxed);
        let bitrate = settings.bitrate.min(available);
        // 初回と、設定や画面の解像度が変わったときに作り直す。
        let is_new = !matches!(&encoder, Some((current, _)) if *current == encoder_settings);
        // Chromium は、コーデックが変わった直後のキーフレームを取りこぼす。もう1枚続けて送らないと、
        // 受信側が再要求するまで約3秒止まる。
        let codec_changed = is_new
            && encoder
                .as_ref()
                .is_some_and(|(current, _)| current.codec != settings.codec);
        let encoded = (|| {
            if is_new {
                drop(encoder.take());
                let new = VideoEncoder::new(&captured.device, encoder_settings, bitrate)?;
                encoder = Some((encoder_settings, new));
            }
            let (_, encoder) = encoder.as_mut().expect("just created");
            if is_new {
                rate = AppliedRate::new(bitrate, now);
            } else if rate.should_change(bitrate, now) {
                encoder.set_bitrate(bitrate)?;
                rate = AppliedRate::new(bitrate, now);
            }
            encoder.encode(&captured.texture, now - started_at, is_new || next.keyframe)
        })();
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(e) => return Err((settings, e)),
        };
        // エンコーダを作り直さずに済む変更でも、適用できたことは知らせる。
        if is_new || confirmed.as_ref() != Some(&settings) {
            let state = VideoState {
                monitor: settings.monitor.clone(),
                size: encoder_settings.output,
                fps: settings.fps,
                bitrate: settings.bitrate,
                codec: settings.codec,
            };
            tracing::info!("video: 配信します: {state:?}");
            control.confirm(&settings, state);
            confirmed = Some(settings.clone());
        }

        if codec_changed {
            control.request_keyframe();
        }

        let Some(data) = encoded else { continue };
        next_frame_at = next_frame_at.max(now + backlog.add(data.len(), bitrate, now));
        let frame = EncodedFrame {
            data,
            codec: settings.codec,
            captured_at: if next.is_fresh { captured.at } else { now },
        };
        match frames.try_send(frame) {
            Ok(()) => {}
            // 送信が追いつかない。溜めると遅延になるので捨て、キーフレームから再開する。
            Err(mpsc::error::TrySendError::Full(_)) => control.request_keyframe(),
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(Exit::Stopped),
        }
    }
}

/// 4:2:0 で符号化できるよう偶数に切り下げる。
fn even((width, height): Size) -> Size {
    (width & !1, height & !1)
}

struct NextFrame {
    captured: Captured,
    settings: VideoSettings,
    is_fresh: bool,
    keyframe: bool,
}

/// 次にエンコードするフレームを待つ。停止されたら None。
fn wait_for_frame(control: &VideoControl, not_before: Instant) -> Result<Option<NextFrame>> {
    let Shared { state, changed, .. } = &*control.0;
    let started_at = Instant::now();
    let mut state = state.lock().unwrap();
    loop {
        if state.stopped {
            return Ok(None);
        }
        let now = Instant::now();
        let wake_at = match &state.latest {
            Some(_) if state.dirty || state.keyframe_requested => not_before,
            Some(_) => started_at + IDLE_INTERVAL,
            None => started_at + FIRST_FRAME_TIMEOUT,
        };
        if wake_at <= now {
            // 画面が静止していると次のフレームも来ないので、待ち続けても回復しない。
            let captured = state.latest.clone().context("最初のフレームが届きません")?;
            return Ok(Some(NextFrame {
                captured,
                settings: state.settings.clone(),
                is_fresh: std::mem::take(&mut state.dirty),
                keyframe: std::mem::take(&mut state.keyframe_requested),
            }));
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
        let size = (frame.width(), frame.height());
        let mut state = self.control.0.state.lock().unwrap();

        let texture = match &state.latest {
            Some(latest) if latest.size == size => latest.texture.clone(),
            _ => create_texture(
                &self.device,
                size,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_USAGE_DEFAULT,
            )?,
        };
        unsafe {
            frame
                .device_context()
                .CopyResource(&texture, frame.as_raw_texture());
        }
        state.latest = Some(Captured {
            texture,
            device: self.device.clone(),
            size,
            at,
        });
        state.dirty = true;
        drop(state);
        self.control.0.changed.notify_one();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        // エンコード側がキャプチャの停止に気づき、別のモニタに切り替える。
        tracing::warn!("video: キャプチャ対象のモニタがなくなりました");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_spaced_out_only_when_they_exceed_the_bitrate() {
        const FRAME: Duration = Duration::from_micros(16_667);
        let start = Instant::now();
        let bytes_per_frame = 1_000_000 / 60 / 8;
        let mut steady = Backlog::new(start);
        assert!((1..600).all(|i| steady
            .add(bytes_per_frame, 1_000_000, start + FRAME * i)
            .is_zero()));

        // 目標の4倍の大きさなら、4分の1ほどの枚数に落ち着く。
        let mut heavy = Backlog::new(start);
        let (mut now, mut sent) = (start, 0);
        while now < start + Duration::from_secs(10) {
            let wait = heavy.add(bytes_per_frame * 4, 1_000_000, now);
            now += wait.max(FRAME);
            sent += 1;
        }
        assert!((150..200).contains(&sent), "{sent}");
    }

    #[test]
    fn bitrate_drops_at_once_but_rises_with_an_interval() {
        let start = Instant::now();
        let applied = AppliedRate::new(4_000_000, start);
        let (soon, later) = (start + RAISE_INTERVAL / 4, start + RAISE_INTERVAL);
        assert!(applied.should_change(2_000_000, start));
        assert!(!applied.should_change(3_000_000, start));
        assert!(applied.should_change(3_000_000, soon));
        assert!(!applied.should_change(3_900_000, later));
        assert!(!applied.should_change(8_000_000, soon));
        assert!(applied.should_change(8_000_000, later));
        assert!(!applied.should_change(4_100_000, later));
    }

    #[tokio::test]
    async fn failed_change_restores_the_last_working_settings() {
        let working = VideoSettings {
            monitor: monitors::primary_id().unwrap(),
            size: None,
            fps: 60,
            bitrate: 12_000_000,
            codec: Codec::H264,
        };
        let broken = VideoSettings {
            fps: 30,
            ..working.clone()
        };
        let control = VideoControl::new(working.clone(), VideoState::default());
        control.confirm(&working, VideoState::default());

        let applying = tokio::spawn({
            let (control, broken) = (control.clone(), broken.clone());
            async move { control.apply(broken).await }
        });
        while control.settings() != broken {
            tokio::task::yield_now().await;
        }
        control.fall_back(&broken, "失敗");
        assert_eq!(applying.await.unwrap(), Err("失敗".to_owned()));
        assert_eq!(control.settings(), working);
    }

    #[test]
    fn missing_monitor_falls_back_to_primary() {
        let settings = VideoSettings {
            monitor: "unplugged".to_owned(),
            size: Some((1280, 720)),
            fps: 60,
            bitrate: 12_000_000,
            codec: Codec::H264,
        };
        let control = VideoControl::new(settings.clone(), VideoState::default());
        control.confirm(&settings, VideoState::default());
        control.fall_back(&settings, "モニタがありません");
        assert_eq!(control.settings().monitor, monitors::primary_id().unwrap());
        assert_eq!(control.settings().size, None);
    }
}
