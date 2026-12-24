//! D3D11 テクスチャの符号化。
//!
//! H.264 は NVENC を使い、画素を GPU から出さない。VP8 / VP9 は NVENC にないため、
//! CPU に読み戻して libvpx で符号化する。

use std::{
    ffi::{CStr, CString},
    ptr,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use bytes::Bytes;
use ffmpeg_next::ffi::*;
use remote_view_protocol::Codec;
use windows::{
    core::Interface,
    Win32::Graphics::{
        Direct3D11::{
            ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
            D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        },
        Dxgi::Common::DXGI_FORMAT_NV12,
    },
};

use crate::converter::{create_texture, Converter, Size};

/// PTS の単位。
const TICKS_PER_SECOND: i32 = 1_000_000;

type Options = &'static [(&'static CStr, &'static CStr)];

const NVENC_OPTIONS: Options = &[
    (c"preset", c"p4"),
    (c"tune", c"ull"),
    (c"profile", c"high"),
    (c"rc", c"cbr"),
    (c"delay", c"0"),
    (c"zerolatency", c"1"),
    // キーフレーム要求に、復号を再開できる IDR で応える。
    (c"forced-idr", c"1"),
];
const VP8_OPTIONS: Options = &[
    (c"deadline", c"realtime"),
    (c"cpu-used", c"10"),
    (c"lag-in-frames", c"0"),
];
const VP9_OPTIONS: Options = &[
    (c"deadline", c"realtime"),
    (c"cpu-used", c"8"),
    (c"lag-in-frames", c"0"),
    (c"row-mt", c"1"),
    (c"tile-columns", c"2"),
];
const VPX_THREADS: i32 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EncoderSettings {
    pub codec: Codec,
    /// 入力テクスチャの大きさ。
    pub source: Size,
    /// 符号化する大きさ。偶数であること。
    pub output: Size,
    pub fps: u32,
}

pub enum VideoEncoder {
    Nvenc(NvencEncoder),
    Vpx(VpxEncoder),
}

impl VideoEncoder {
    /// `bitrate` は bps。
    pub fn new(device: &ID3D11Device, settings: EncoderSettings, bitrate: u32) -> Result<Self> {
        Ok(match settings.codec {
            Codec::H264 => Self::Nvenc(NvencEncoder::new(device, settings, bitrate)?),
            Codec::Vp8 | Codec::Vp9 => Self::Vpx(VpxEncoder::new(device, settings, bitrate)?),
        })
    }

    /// 次のフレームからビットレートを変える。どのエンコーダもキーフレームを出すので、頻繁には呼ばないこと。
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        match self {
            Self::Nvenc(encoder) => {
                encoder.set_bitrate(bitrate);
            }
            // ffmpeg の libvpx は途中で変えられないので、作り直す。
            Self::Vpx(encoder) => {
                *encoder = VpxEncoder::new(&encoder.device, encoder.settings, bitrate)?;
            }
        }
        Ok(())
    }

    /// 1フレームを符号化する。`texture` は `settings.source` の大きさの BGRA であること。
    /// エンコーダがフレームを間引いたときは None。
    pub fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<Option<Bytes>> {
        match self {
            Self::Nvenc(encoder) => encoder.encode(texture, timestamp, keyframe),
            Self::Vpx(encoder) => encoder.encode(texture, timestamp, keyframe),
        }
    }
}

/// 1フレームの大きさを抑え、送信待ちによる遅延を防ぐ。
fn nvenc_buffer_size(bitrate: u32, fps: u32) -> i32 {
    (bitrate / fps * 2) as i32
}

pub struct NvencEncoder {
    fps: u32,
    codec: CodecContext,
    frames: FramePool,
    d3d_context: ID3D11DeviceContext,
    /// 拡大縮小が不要なら None。
    scaler: Option<Converter>,
}

impl NvencEncoder {
    fn new(device: &ID3D11Device, settings: EncoderSettings, bitrate: u32) -> Result<Self> {
        let scaler = (settings.source != settings.output)
            .then(|| Converter::new(device, settings.source, settings.output))
            .transpose()?;
        let frames = FramePool::new(device, settings.output)?;
        let codec = CodecContext::open(c"h264_nvenc", settings, bitrate, NVENC_OPTIONS, |ctx| {
            ctx.pix_fmt = AVPixelFormat::AV_PIX_FMT_D3D11;
            ctx.rc_buffer_size = nvenc_buffer_size(bitrate, settings.fps);
            // SAFETY: frames は有効。参照の所有権は ctx に移る。
            ctx.hw_frames_ctx = unsafe { av_buffer_ref(frames.0) };
        })?;
        Ok(Self {
            fps: settings.fps,
            codec,
            frames,
            d3d_context: unsafe { device.GetImmediateContext()? },
            scaler,
        })
    }

    /// 値を変えておくと、ffmpeg が次のフレームで反映する。
    fn set_bitrate(&mut self, bitrate: u32) {
        // SAFETY: ctx は有効で、符号化と同じスレッドから変更している。
        let ctx = unsafe { &mut *self.codec.ctx };
        ctx.bit_rate = bitrate.into();
        ctx.rc_max_rate = bitrate.into();
        ctx.rc_buffer_size = nvenc_buffer_size(bitrate, self.fps);
    }

    fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<Option<Bytes>> {
        let frame = Frame::new()?;
        // SAFETY: テクスチャは frame が保持しており、この関数の間は有効。
        unsafe {
            check(av_hwframe_get_buffer(self.frames.0, frame.0, 0))?;
            // プールを固定長にしていないので、data[0] は配列でない単独のテクスチャ。
            let target = (*frame.0).data[0].cast();
            let target =
                ID3D11Texture2D::from_raw_borrowed(&target).context("テクスチャがありません")?;
            match &self.scaler {
                Some(scaler) => scaler.convert(texture, target)?,
                None => self.d3d_context.CopyResource(target, texture),
            }
        }
        self.codec.encode(&frame, timestamp, keyframe)
    }
}

pub struct VpxEncoder {
    device: ID3D11Device,
    settings: EncoderSettings,
    codec: CodecContext,
    converter: Converter,
    d3d_context: ID3D11DeviceContext,
    nv12: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    frame: Frame,
    output: Size,
}

impl VpxEncoder {
    fn new(device: &ID3D11Device, settings: EncoderSettings, bitrate: u32) -> Result<Self> {
        let (name, options) = match settings.codec {
            Codec::Vp9 => (c"libvpx-vp9", VP9_OPTIONS),
            _ => (c"libvpx", VP8_OPTIONS),
        };
        let codec = CodecContext::open(name, settings, bitrate, options, |ctx| {
            ctx.pix_fmt = AVPixelFormat::AV_PIX_FMT_YUV420P;
            ctx.colorspace = AVColorSpace::AVCOL_SPC_SMPTE170M;
            ctx.color_range = AVColorRange::AVCOL_RANGE_MPEG;
            // 最小 = 最大 = 目標のとき CBR になる。
            ctx.rc_min_rate = ctx.bit_rate;
            ctx.rc_buffer_size = (bitrate / 2) as i32;
            ctx.thread_count = VPX_THREADS;
        })?;
        let texture = |usage| create_texture(device, settings.output, DXGI_FORMAT_NV12, usage);
        let frame = Frame::new()?;
        // SAFETY: frame は有効。必要な項目を設定してから領域を確保する。
        unsafe {
            (*frame.0).format = AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
            (*frame.0).width = settings.output.0 as i32;
            (*frame.0).height = settings.output.1 as i32;
            check(av_frame_get_buffer(frame.0, 0))?;
        }
        Ok(Self {
            device: device.clone(),
            settings,
            codec,
            converter: Converter::new(device, settings.source, settings.output)?,
            d3d_context: unsafe { device.GetImmediateContext()? },
            nv12: texture(D3D11_USAGE_DEFAULT)?,
            staging: texture(D3D11_USAGE_STAGING)?,
            frame,
            output: settings.output,
        })
    }

    fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<Option<Bytes>> {
        self.converter.convert(texture, &self.nv12)?;
        // SAFETY: Map が成功している間だけ、NV12 として定められた範囲を読む。
        unsafe {
            check(av_frame_make_writable(self.frame.0))?;
            self.d3d_context.CopyResource(&self.staging, &self.nv12);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.d3d_context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            self.copy_planes(mapped.pData.cast(), mapped.RowPitch as usize);
            self.d3d_context.Unmap(&self.staging, 0);
        }
        self.codec.encode(&self.frame, timestamp, keyframe)
    }

    /// NV12（Y 面 + UV 交互の面）を YUV420P の3面に移す。
    unsafe fn copy_planes(&self, source: *const u8, pitch: usize) {
        let (width, height) = (self.output.0 as usize, self.output.1 as usize);
        let frame = &*self.frame.0;
        let row = |plane: usize, y: usize, len: usize| {
            let start = frame.data[plane].add(y * frame.linesize[plane] as usize);
            std::slice::from_raw_parts_mut(start, len)
        };
        for y in 0..height {
            row(0, y, width)
                .copy_from_slice(std::slice::from_raw_parts(source.add(y * pitch), width));
        }
        let chroma = source.add(height * pitch);
        for y in 0..height / 2 {
            let uv = std::slice::from_raw_parts(chroma.add(y * pitch), width);
            let (u, v) = (row(1, y, width / 2), row(2, y, width / 2));
            for ((uv, u), v) in uv.as_chunks::<2>().0.iter().zip(u).zip(v) {
                *u = uv[0];
                *v = uv[1];
            }
        }
    }
}

struct CodecContext {
    ctx: *mut AVCodecContext,
    packet: *mut AVPacket,
}

impl CodecContext {
    fn open(
        name: &CStr,
        settings: EncoderSettings,
        bitrate: u32,
        options: Options,
        configure: impl FnOnce(&mut AVCodecContext),
    ) -> Result<Self> {
        // SAFETY: 確保したポインタは null を確認してから使う。途中で失敗しても Drop が解放する。
        unsafe {
            let codec = avcodec_find_encoder_by_name(name.as_ptr());
            ensure!(!codec.is_null(), "{name:?} がありません");
            let this = Self {
                ctx: avcodec_alloc_context3(codec),
                packet: av_packet_alloc(),
            };
            ensure!(!this.ctx.is_null() && !this.packet.is_null(), "メモリ不足");

            let ctx = &mut *this.ctx;
            ctx.width = settings.output.0 as i32;
            ctx.height = settings.output.1 as i32;
            ctx.time_base = AVRational {
                num: 1,
                den: TICKS_PER_SECOND,
            };
            ctx.framerate = AVRational {
                num: settings.fps as i32,
                den: 1,
            };
            // キーフレームは要求されたときだけ出す。定期的に出すと、そのたびに帯域が跳ねる。
            ctx.gop_size = i32::MAX;
            ctx.max_b_frames = 0;
            ctx.bit_rate = bitrate.into();
            ctx.rc_max_rate = bitrate.into();
            ctx.flags |= AV_CODEC_FLAG_LOW_DELAY as i32;
            configure(ctx);

            for (key, value) in options {
                check(av_opt_set(ctx.priv_data, key.as_ptr(), value.as_ptr(), 0))
                    .with_context(|| format!("{name:?} のオプション {key:?}"))?;
            }
            check(avcodec_open2(this.ctx, codec, ptr::null_mut()))
                .with_context(|| format!("{name:?} を開けません"))?;
            Ok(this)
        }
    }

    /// 遅延なしの設定なので、送ったフレームの結果はその場で得られる。
    fn encode(
        &mut self,
        frame: &Frame,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<Option<Bytes>> {
        // SAFETY: ctx、packet、frame はいずれも有効。packet の中身は複製してから解放する。
        unsafe {
            (*frame.0).pts = timestamp.as_micros() as i64;
            (*frame.0).pict_type = if keyframe {
                AVPictureType::AV_PICTURE_TYPE_I
            } else {
                AVPictureType::AV_PICTURE_TYPE_NONE
            };
            check(avcodec_send_frame(self.ctx, frame.0)).context("符号化に失敗しました")?;
            let code = avcodec_receive_packet(self.ctx, self.packet);
            if code == AVERROR(libc::EAGAIN) {
                return Ok(None);
            }
            check(code).context("符号化結果を取得できません")?;
            let packet = &*self.packet;
            let data = Bytes::copy_from_slice(std::slice::from_raw_parts(
                packet.data,
                packet.size as usize,
            ));
            av_packet_unref(self.packet);
            Ok(Some(data))
        }
    }
}

impl Drop for CodecContext {
    fn drop(&mut self) {
        // SAFETY: どちらも null を許す。
        unsafe {
            avcodec_free_context(&mut self.ctx);
            av_packet_free(&mut self.packet);
        }
    }
}

struct Frame(*mut AVFrame);

impl Frame {
    fn new() -> Result<Self> {
        let frame = unsafe { av_frame_alloc() };
        ensure!(!frame.is_null(), "av_frame_alloc");
        Ok(Self(frame))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { av_frame_free(&mut self.0) };
    }
}

/// キャプチャと同じデバイス上の、NVENC へ渡すテクスチャのプール。
struct FramePool(*mut AVBufferRef);

impl FramePool {
    fn new(device: &ID3D11Device, (width, height): Size) -> Result<Self> {
        // SAFETY: 確保したポインタは null を確認してから使い、参照はラッパーが解放する。
        unsafe {
            let hw_device = Self(av_hwdevice_ctx_alloc(
                AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            ));
            ensure!(!hw_device.0.is_null(), "av_hwdevice_ctx_alloc");
            let ctx = (*hw_device.0).data.cast::<AVHWDeviceContext>();
            let d3d11 = (*ctx).hwctx.cast::<AVD3D11VADeviceContext>();
            // 参照1つ分の所有権を渡す。FFmpeg が解放する。
            (*d3d11).device = device.clone().into_raw().cast();
            check(av_hwdevice_ctx_init(hw_device.0)).context("D3D11 デバイスを初期化できません")?;

            let frames = Self(av_hwframe_ctx_alloc(hw_device.0));
            ensure!(!frames.0.is_null(), "av_hwframe_ctx_alloc");
            let ctx = (*frames.0).data.cast::<AVHWFramesContext>();
            (*ctx).format = AVPixelFormat::AV_PIX_FMT_D3D11;
            (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_BGRA;
            (*ctx).width = width as i32;
            (*ctx).height = height as i32;
            let d3d11 = (*ctx).hwctx.cast::<AVD3D11VAFramesContext>();
            (*d3d11).BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
            check(av_hwframe_ctx_init(frames.0)).context("フレームプールを作成できません")?;
            Ok(frames)
        }
    }
}

impl Drop for FramePool {
    fn drop(&mut self) {
        unsafe { av_buffer_unref(&mut self.0) };
    }
}

fn check(code: i32) -> Result<()> {
    if code >= 0 {
        return Ok(());
    }
    let mut buffer = [0; AV_ERROR_MAX_STRING_SIZE];
    // SAFETY: av_strerror は終端付きの文字列を buffer に書く。
    let message = unsafe {
        av_strerror(code, buffer.as_mut_ptr(), buffer.len());
        CString::from(CStr::from_ptr(buffer.as_ptr()))
    };
    anyhow::bail!("ffmpeg: {}", message.to_string_lossy())
}

/// NVENC のある GPU が必要。
#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    use super::*;

    /// 同じ画面を続けて符号化し、キーフレームの位置と、復号した画素の色を確かめる。
    fn check_codec(codec: Codec, output: Size, is_keyframe: fn(&[u8]) -> bool) {
        let source = (1280, 720);
        let (device, context) = windows_capture::d3d11::create_d3d_device().unwrap();
        let texture = create_texture(
            &device,
            source,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
        )
        .unwrap();
        // 濃いめの橙色で塗る。RGB = (230, 120, 30)
        unsafe {
            let mut view = None;
            device
                .CreateRenderTargetView(&texture, None, Some(&mut view))
                .unwrap();
            let color = [230.0 / 255.0, 120.0 / 255.0, 30.0 / 255.0, 1.0];
            context.ClearRenderTargetView(view.as_ref().unwrap(), &color);
        }

        let settings = EncoderSettings {
            codec,
            source,
            output,
            fps: 60,
        };
        let mut encoder = VideoEncoder::new(&device, settings, 8_000_000).unwrap();
        let packets: Vec<_> = (0..20)
            .map(|i| {
                encoder
                    .encode(&texture, Duration::from_millis(i * 16), i == 0 || i == 10)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{codec:?}: frame {i} was not returned"))
            })
            .collect();
        for (i, packet) in packets.iter().enumerate() {
            assert_eq!(is_keyframe(packet), i == 0 || i == 10, "{codec:?} {i}");
        }

        let (size, yuv) = decode_last(codec, &packets);
        assert_eq!(size, output, "{codec:?}");
        // BT.601 リミテッドレンジでの理論値。
        for (actual, expected) in yuv.into_iter().zip([139, 72, 183]) {
            assert!(actual.abs_diff(expected) <= 4, "{codec:?}: {yuv:?}");
        }
    }

    /// 最後のフレームの大きさと、中央の画素 (Y, U, V)。
    fn decode_last(codec: Codec, packets: &[Bytes]) -> (Size, [u8; 3]) {
        use ffmpeg_next::{codec as av, decoder, frame, Packet};
        let id = match codec {
            Codec::H264 => av::Id::H264,
            Codec::Vp8 => av::Id::VP8,
            Codec::Vp9 => av::Id::VP9,
        };
        let context = av::Context::new_with_codec(decoder::find(id).unwrap());
        let mut decoder = context.decoder().video().unwrap();
        let mut last = frame::Video::empty();
        let mut frame = frame::Video::empty();
        for packet in packets {
            decoder.send_packet(&Packet::copy(packet)).unwrap();
            while decoder.receive_frame(&mut frame).is_ok() {
                last = frame.clone();
            }
        }
        decoder.send_eof().unwrap();
        while decoder.receive_frame(&mut frame).is_ok() {
            last = frame.clone();
        }
        let (width, height) = (last.width(), last.height());
        let pixel = |plane: usize, x: u32, y: u32| {
            last.data(plane)[y as usize * last.stride(plane) + x as usize]
        };
        (
            (width, height),
            [
                pixel(0, width / 2, height / 2),
                pixel(1, width / 4, height / 4),
                pixel(2, width / 4, height / 4),
            ],
        )
    }

    fn h264_has_idr_with_headers(data: &[u8]) -> bool {
        let types: Vec<_> = data
            .windows(4)
            .filter(|w| w[..3] == [0, 0, 1])
            .map(|w| w[3] & 0x1f)
            .collect();
        // SPS も一緒に届くので、途中からでも復号できる。
        types.contains(&5) && types.contains(&7)
    }

    #[test]
    fn h264_native_and_scaled() {
        check_codec(Codec::H264, (1280, 720), h264_has_idr_with_headers);
        check_codec(Codec::H264, (854, 480), h264_has_idr_with_headers);
    }

    #[test]
    fn vp8_native_and_scaled() {
        let is_keyframe = |data: &[u8]| data[0] & 1 == 0;
        check_codec(Codec::Vp8, (1280, 720), is_keyframe);
        check_codec(Codec::Vp8, (854, 480), is_keyframe);
    }

    #[test]
    fn vp9_native_and_scaled() {
        // 先頭は frame_marker(2) profile(2) show_existing(1) frame_type(1)
        let is_keyframe = |data: &[u8]| data[0] & 0b100 == 0;
        check_codec(Codec::Vp9, (1280, 720), is_keyframe);
        check_codec(Codec::Vp9, (854, 480), is_keyframe);
    }

    /// 毎フレーム違うノイズを符号化し、変更後の量が目標に近いことを確かめる。
    #[test]
    fn nvenc_changes_bitrate() {
        let size = (1280, 720);
        let (device, context) = windows_capture::d3d11::create_d3d_device().unwrap();
        let texture = create_texture(
            &device,
            size,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
        )
        .unwrap();
        let settings = EncoderSettings {
            codec: Codec::H264,
            source: size,
            output: size,
            fps: 60,
        };
        let mut encoder = VideoEncoder::new(&device, settings, 8_000_000).unwrap();
        // 1枚分より長いノイズを1度だけ作り、読む位置をずらして毎フレーム違う画面にする。
        const SHIFT: usize = 4 * 97;
        let mut noise = vec![0u8; (size.0 * size.1 * 4) as usize + 180 * SHIFT];
        rand::fill(&mut noise[..]);
        // 強いノイズは、最低の画質でも目標まで縮まない。
        noise.iter_mut().for_each(|value| *value = 100 + *value / 8);
        let mut average = |bitrate: Option<u32>, first: u64| {
            if let Some(bitrate) = bitrate {
                encoder.set_bitrate(bitrate).unwrap();
            }
            let mut bytes = 0;
            for i in first..first + 60 {
                unsafe {
                    context.UpdateSubresource(
                        &texture,
                        0,
                        None,
                        noise[i as usize * SHIFT..].as_ptr().cast(),
                        size.0 * 4,
                        0,
                    );
                }
                let data = encoder
                    .encode(&texture, Duration::from_micros(i * 16_667), i == 0)
                    .unwrap()
                    .unwrap();
                // 変更した直後のフレームだけがキーフレームになる。
                assert_eq!(h264_has_idr_with_headers(&data), i == first, "{i}");
                if i >= first + 20 {
                    bytes += data.len();
                }
            }
            (bytes * 8) as f64 / 40.0 * 60.0
        };
        for (i, bitrate) in [None, Some(2_000_000), Some(6_000_000)]
            .into_iter()
            .enumerate()
        {
            let target = f64::from(bitrate.unwrap_or(8_000_000));
            let actual = average(bitrate, i as u64 * 60);
            assert!(
                (0.5 * target..1.5 * target).contains(&actual),
                "{target}: {actual}"
            );
        }
    }
}
