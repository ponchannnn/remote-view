//! Windows の音声（出力デバイスのループバック）とマイクの取得、Opus エンコード。

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use bytes::Bytes;
use ffmpeg_next::{
    codec::{self, encoder},
    format::sample::{Sample, Type},
    frame, ChannelLayout, Dictionary, Packet,
};
use remote_view_protocol::{AudioDevice, AUDIO_DEFAULT, AUDIO_OFF};
use tokio::sync::{mpsc, watch};
use wasapi::{
    AudioCaptureClient, AudioClient, Device, DeviceEnumerator, Direction, Handle, SampleType,
    StreamMode, WaveFormat,
};

const SAMPLE_RATE: usize = 48_000;
const CHANNELS: usize = 2;
const BYTES_PER_FRAME: usize = CHANNELS * size_of::<f32>();
/// 1パケットの長さ。
const CHUNK: Duration = Duration::from_millis(10);
const CHUNK_FRAMES: usize = SAMPLE_RATE / 100;
const CHUNK_BYTES: usize = CHUNK_FRAMES * BYTES_PER_FRAME;

/// これだけデータが来なければ、何も再生されていないとみなして無音で埋める。
const SILENCE_AFTER: Duration = Duration::from_millis(50);
/// 音声デバイスと PC の時計のずれが、これを超えたら合わせ直す。
const MAX_DRIFT: Duration = Duration::from_millis(100);
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const REOPEN_INTERVAL: Duration = Duration::from_secs(2);
/// OFF の間に選択を読み直す間隔。変更にはこれを待たずに気づく。
const OFF_POLL_LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 出力デバイスで再生中の音。
    System,
    Mic,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::System => "system-audio",
            Self::Mic => "mic",
        }
    }

    fn device_direction(self) -> Direction {
        match self {
            Self::System => Direction::Render,
            Self::Mic => Direction::Capture,
        }
    }

    fn bitrate(self) -> usize {
        match self {
            Self::System => 128_000,
            Self::Mic => 64_000,
        }
    }
}

pub struct EncodedAudio {
    pub data: Bytes,
    pub captured_at: Instant,
}

/// 専用スレッドで取得を始める。`output` の受信側が破棄されると、デバイスを閉じて終わる。
/// `selection` は `off`、`default`、またはデバイスの ID で、途中で変えられる。
///
/// デバイスがない・途中で外れた場合は、使えるようになるまで開き直しを試みる。
pub fn start(
    source: Source,
    selection: watch::Receiver<String>,
    output: mpsc::Sender<EncodedAudio>,
) -> Result<()> {
    std::thread::Builder::new()
        .name(source.name().to_owned())
        .spawn(move || {
            if let Err(e) = run(source, selection, &output) {
                tracing::error!("{}: {e:#}", source.name());
            }
        })?;
    Ok(())
}

/// 利用できるデバイスの一覧。(出力, 入力)
pub fn devices() -> Result<(Vec<AudioDevice>, Vec<AudioDevice>)> {
    init_com()?;
    let enumerator = DeviceEnumerator::new()?;
    let list = |direction| -> Result<Vec<AudioDevice>> {
        // デバイスが1つもなければ、既定のデバイスもない。
        let default = enumerator
            .get_default_device(direction)
            .and_then(|device| device.get_id())
            .ok();
        enumerator
            .get_device_collection(direction)?
            .into_iter()
            .map(|device| {
                let device = device?;
                let id = device.get_id()?;
                Ok(AudioDevice {
                    name: device.get_friendlyname()?,
                    default: Some(&id) == default.as_ref(),
                    id,
                })
            })
            .collect()
    };
    Ok((list(Direction::Render)?, list(Direction::Capture)?))
}

fn init_com() -> Result<()> {
    wasapi::initialize_mta()
        .ok()
        .context("COM を初期化できません")
}

fn run(
    source: Source,
    mut selection: watch::Receiver<String>,
    output: &mpsc::Sender<EncodedAudio>,
) -> Result<()> {
    init_com()?;
    let mut stream = AudioStream {
        encoder: OpusEncoder::new(source.bitrate())?,
        output,
        next_at: Instant::now(),
    };
    let mut last_error = String::new();
    while !output.is_closed() {
        let selected = selection.borrow_and_update().clone();
        // 選択が変わるか終了するまで待つ。
        let wait = |limit: Duration| {
            let until = Instant::now() + limit;
            while Instant::now() < until && !output.is_closed() && !is_changed(&selection) {
                std::thread::sleep(CHUNK);
            }
        };
        if selected == AUDIO_OFF {
            wait(OFF_POLL_LIMIT);
            continue;
        }
        let result = Capture::open(source, &selected).and_then(|capture| {
            tracing::info!("{}: {} を開きました", source.name(), capture.device_name);
            last_error.clear();
            let result = stream.forward(source, &selected, &selection, capture);
            // ここまでに capture は破棄され、デバイスは閉じている。
            tracing::info!("{}: 閉じました", source.name());
            result
        });
        if let Err(e) = result {
            // 同じ理由で失敗し続けても、ログは1回だけにする。
            let error = format!("{e:#}");
            if error != last_error {
                tracing::warn!("{}: {error}", source.name());
                last_error = error;
            }
            wait(REOPEN_INTERVAL);
        }
    }
    Ok(())
}

fn is_changed(selection: &watch::Receiver<String>) -> bool {
    selection.has_changed().unwrap_or(false)
}

struct AudioStream<'a> {
    encoder: OpusEncoder,
    output: &'a mpsc::Sender<EncodedAudio>,
    /// 次に送るデータの時刻。音が途切れて聞こえないよう、必ず CHUNK ずつ進める。
    next_at: Instant,
}

impl AudioStream<'_> {
    /// 受信側がなくなるか、使うべきデバイスが変わったら Ok で戻る。
    fn forward(
        &mut self,
        source: Source,
        selected: &str,
        selection: &watch::Receiver<String>,
        capture: Capture,
    ) -> Result<()> {
        let mut pending = VecDeque::new();
        let mut last_data_at = Instant::now();
        let mut device_checked_at = Instant::now();

        while !self.output.is_closed() && !is_changed(selection) {
            // 何も再生されていない間は通知が来ず、時間切れになる。
            let _ = capture.ready.wait_for_event(CHUNK.as_millis() as u32);
            if capture.read(&mut pending)? {
                last_data_at = Instant::now();
            }
            while pending.len() >= CHUNK_BYTES {
                let chunk: Vec<u8> = pending.drain(..CHUNK_BYTES).collect();
                self.push(&chunk)?;
            }

            if last_data_at.elapsed() > SILENCE_AFTER {
                pending.resize(pending.len().next_multiple_of(CHUNK_BYTES), 0);
                while self.next_at + SILENCE_AFTER < Instant::now() {
                    let mut chunk: Vec<u8> =
                        pending.drain(..pending.len().min(CHUNK_BYTES)).collect();
                    chunk.resize(CHUNK_BYTES, 0);
                    self.push(&chunk)?;
                }
            }

            if selected == AUDIO_DEFAULT && device_checked_at.elapsed() > DEVICE_CHECK_INTERVAL {
                device_checked_at = Instant::now();
                if find_device(source, selected)?.get_id()? != capture.device_id {
                    tracing::info!("{}: 既定のデバイスが変わりました", source.name());
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, chunk: &[u8]) -> Result<()> {
        let now = Instant::now();
        if self.next_at > now + MAX_DRIFT {
            return Ok(()); // デバイスの時計が速い。1つ捨てて追いつかせる。
        }
        if self.next_at + MAX_DRIFT < now {
            self.next_at = now; // 開き直しなどで間が空いた。
        }
        let audio = EncodedAudio {
            data: self.encoder.encode(chunk)?,
            captured_at: self.next_at,
        };
        self.next_at += CHUNK;
        // 送信が詰まっているときは、溜めずに捨てる。
        let _ = self.output.try_send(audio);
        Ok(())
    }
}

struct Capture {
    device_id: String,
    device_name: String,
    client: AudioClient,
    reader: AudioCaptureClient,
    ready: Handle,
}

impl Capture {
    fn open(source: Source, selected: &str) -> Result<Self> {
        let device = find_device(source, selected)?;
        let mut client = device.get_iaudioclient()?;
        let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None);
        let (_, min_period) = client.get_device_period()?;
        // 出力デバイスを録音方向で初期化すると、ループバックになる。
        client.initialize_client(
            &format,
            Direction::Capture,
            StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: min_period,
            },
            None,
        )?;
        let ready = client.set_get_eventhandle()?;
        let reader = client.get_audiocaptureclient()?;
        client.start_stream()?;
        Ok(Self {
            device_id: device.get_id()?,
            device_name: device.get_friendlyname()?,
            client,
            reader,
            ready,
        })
    }

    /// 届いているデータをすべて読む。1つでもあれば true。
    fn read(&self, buffer: &mut VecDeque<u8>) -> Result<bool> {
        let mut received = false;
        while self
            .reader
            .get_next_packet_size()?
            .is_some_and(|frames| frames > 0)
        {
            let start = buffer.len();
            let info = self.reader.read_from_device_to_deque(buffer)?;
            if info.flags.silent {
                // 無音の印が付いたデータの中身は不定。
                buffer.range_mut(start..).for_each(|byte| *byte = 0);
            }
            received = true;
        }
        Ok(received)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.client.stop_stream();
    }
}

fn find_device(source: Source, selected: &str) -> Result<Device> {
    let enumerator = DeviceEnumerator::new()?;
    if selected == AUDIO_DEFAULT {
        enumerator
            .get_default_device(source.device_direction())
            .context("既定のデバイスがありません")
    } else {
        enumerator
            .get_device(selected)
            .context("選択されたデバイスがありません")
    }
}

struct OpusEncoder {
    encoder: encoder::Audio,
    frame: frame::Audio,
    next_pts: i64,
}

impl OpusEncoder {
    fn new(bitrate: usize) -> Result<Self> {
        let codec = encoder::find_by_name("libopus").context("libopus がありません")?;
        let format = Sample::F32(Type::Packed);
        let mut encoder = codec::Context::new_with_codec(codec).encoder().audio()?;
        encoder.set_rate(SAMPLE_RATE as i32);
        encoder.set_format(format);
        encoder.set_channel_layout(ChannelLayout::STEREO);
        encoder.set_bit_rate(bitrate);
        encoder.set_time_base((1, SAMPLE_RATE as i32));
        let options =
            Dictionary::from_iter([("application", "lowdelay"), ("frame_duration", "10")]);
        let encoder = encoder.open_with(options)?;
        if encoder.frame_size() as usize != CHUNK_FRAMES {
            bail!("Opus のフレーム長が想定と違います");
        }
        Ok(Self {
            encoder,
            frame: frame::Audio::new(format, CHUNK_FRAMES, ChannelLayout::STEREO),
            next_pts: 0,
        })
    }

    /// `chunk` は CHUNK_BYTES 分の f32 ステレオ。
    fn encode(&mut self, chunk: &[u8]) -> Result<Bytes> {
        self.frame.data_mut(0)[..CHUNK_BYTES].copy_from_slice(chunk);
        self.frame.set_pts(Some(self.next_pts));
        self.next_pts += CHUNK_FRAMES as i64;
        self.encoder.send_frame(&self.frame)?;
        let mut packet = Packet::empty();
        self.encoder.receive_packet(&mut packet)?;
        Ok(Bytes::copy_from_slice(
            packet.data().context("Opus の出力が空です")?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_encodes_each_chunk_immediately() {
        let mut encoder = OpusEncoder::new(128_000).unwrap();
        for i in 0..10 {
            let chunk: Vec<u8> = (0..CHUNK_FRAMES * CHANNELS)
                .flat_map(|n| (((i * 960 + n) as f32 * 0.05).sin() * 0.5).to_ne_bytes())
                .collect();
            assert!(encoder.encode(&chunk).unwrap().len() > 20);
        }
    }

    #[test]
    fn stops_when_receiver_is_dropped() {
        let (output, received) = mpsc::channel(1);
        drop(received);
        let (_selection, selected) = watch::channel(AUDIO_DEFAULT.to_owned());
        run(Source::System, selected, &output).unwrap();
    }
}
