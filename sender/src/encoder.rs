//! D3D11 テクスチャを NVENC で H.264 にする。画素は GPU から出さない。

use std::{
    ffi::{CStr, CString},
    ptr,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use bytes::Bytes;
use ffmpeg_next::ffi::*;
use windows::{
    core::Interface,
    Win32::Graphics::Direct3D11::{
        ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
    },
};

/// PTS の単位。
const TICKS_PER_SECOND: i32 = 1_000_000;

const OPTIONS: [(&CStr, &CStr); 7] = [
    (c"preset", c"p4"),
    (c"tune", c"ull"),
    (c"profile", c"high"),
    (c"rc", c"cbr"),
    (c"delay", c"0"),
    (c"zerolatency", c"1"),
    // キーフレーム要求に、復号を再開できる IDR で応える。
    (c"forced-idr", c"1"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EncoderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// bps
    pub bitrate: u32,
}

pub struct VideoEncoder {
    // 解放漏れを防ぐため、生成の途中で失敗しても Drop が残りを解放する。
    codec: *mut AVCodecContext,
    frames: *mut AVBufferRef,
    packet: *mut AVPacket,
    d3d_context: ID3D11DeviceContext,
}

impl VideoEncoder {
    pub fn new(device: &ID3D11Device, settings: EncoderSettings) -> Result<Self> {
        let mut encoder = Self {
            codec: ptr::null_mut(),
            frames: ptr::null_mut(),
            packet: ptr::null_mut(),
            d3d_context: unsafe { device.GetImmediateContext()? },
        };
        // SAFETY: 確保した各ポインタは null を確認してから使い、所有権は encoder が持つ。
        unsafe {
            encoder.packet = av_packet_alloc();
            ensure!(!encoder.packet.is_null(), "av_packet_alloc");
            encoder.frames = create_frame_pool(device, settings)?;
            encoder.open(settings)?;
        }
        Ok(encoder)
    }

    unsafe fn open(&mut self, settings: EncoderSettings) -> Result<()> {
        let codec = avcodec_find_encoder_by_name(c"h264_nvenc".as_ptr());
        ensure!(!codec.is_null(), "h264_nvenc がありません");
        self.codec = avcodec_alloc_context3(codec);
        ensure!(!self.codec.is_null(), "avcodec_alloc_context3");

        let fps = settings.fps as i32;
        let ctx = &mut *self.codec;
        ctx.width = settings.width as i32;
        ctx.height = settings.height as i32;
        ctx.pix_fmt = AVPixelFormat::AV_PIX_FMT_D3D11;
        ctx.time_base = AVRational {
            num: 1,
            den: TICKS_PER_SECOND,
        };
        ctx.framerate = AVRational { num: fps, den: 1 };
        // IDR は要求されたときだけ出す。定期的に出すと、そのたびに帯域が跳ねる。
        ctx.gop_size = i32::MAX;
        ctx.max_b_frames = 0;
        ctx.bit_rate = settings.bitrate.into();
        ctx.rc_max_rate = settings.bitrate.into();
        // 1フレームの大きさを抑え、送信待ちによる遅延を防ぐ。
        ctx.rc_buffer_size = settings.bitrate as i32 / fps * 2;
        ctx.flags |= AV_CODEC_FLAG_LOW_DELAY as i32;
        ctx.hw_frames_ctx = av_buffer_ref(self.frames);
        ensure!(!ctx.hw_frames_ctx.is_null(), "av_buffer_ref");

        for (name, value) in OPTIONS {
            check(av_opt_set(ctx.priv_data, name.as_ptr(), value.as_ptr(), 0))
                .with_context(|| format!("NVENC のオプション {name:?}"))?;
        }
        check(avcodec_open2(self.codec, codec, ptr::null_mut())).context("NVENC を開けません")
    }

    /// 1フレームを符号化する。`texture` は作成時と同じ大きさの BGRA であること。
    pub fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<Bytes> {
        // SAFETY: frame はこの関数の中だけで使う。プールのテクスチャは frame が保持している。
        unsafe {
            let mut frame = av_frame_alloc();
            ensure!(!frame.is_null(), "av_frame_alloc");
            let result = self.fill_and_send(frame, texture, timestamp, keyframe);
            av_frame_free(&mut frame);
            result.context("フレームを符号化できません")?;
            self.receive()
        }
    }

    unsafe fn fill_and_send(
        &mut self,
        frame: *mut AVFrame,
        texture: &ID3D11Texture2D,
        timestamp: Duration,
        keyframe: bool,
    ) -> Result<()> {
        check(av_hwframe_get_buffer(self.frames, frame, 0))?;
        // D3D11 のフレームは data[0] がテクスチャ、data[1] が配列内の位置。
        let target = (*frame).data[0].cast();
        let index = (*frame).data[1] as usize as u32;
        let target =
            ID3D11Texture2D::from_raw_borrowed(&target).context("テクスチャがありません")?;
        self.d3d_context
            .CopySubresourceRegion(target, index, 0, 0, 0, texture, 0, None);

        (*frame).pts = timestamp.as_micros() as i64;
        (*frame).pict_type = if keyframe {
            AVPictureType::AV_PICTURE_TYPE_I
        } else {
            AVPictureType::AV_PICTURE_TYPE_NONE
        };
        check(avcodec_send_frame(self.codec, frame))
    }

    /// 遅延なしの設定なので、送ったフレームの結果が必ずその場で得られる。
    unsafe fn receive(&mut self) -> Result<Bytes> {
        check(avcodec_receive_packet(self.codec, self.packet)).context("符号化結果がありません")?;
        let packet = &*self.packet;
        let data = Bytes::copy_from_slice(std::slice::from_raw_parts(
            packet.data,
            packet.size as usize,
        ));
        av_packet_unref(self.packet);
        Ok(data)
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        // SAFETY: いずれも null を許し、解放後に null を書き戻す。
        unsafe {
            avcodec_free_context(&mut self.codec);
            av_buffer_unref(&mut self.frames);
            av_packet_free(&mut self.packet);
        }
    }
}

/// キャプチャと同じデバイス上に、NVENC へ渡すテクスチャのプールを作る。
unsafe fn create_frame_pool(
    device: &ID3D11Device,
    settings: EncoderSettings,
) -> Result<*mut AVBufferRef> {
    let mut hw_device = av_hwdevice_ctx_alloc(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA);
    ensure!(!hw_device.is_null(), "av_hwdevice_ctx_alloc");
    let device_ctx = (*hw_device).data.cast::<AVHWDeviceContext>();
    let d3d11 = (*device_ctx).hwctx.cast::<AVD3D11VADeviceContext>();
    // 参照1つ分の所有権を渡す。FFmpeg が解放する。
    (*d3d11).device = device.clone().into_raw().cast();

    let mut frames = ptr::null_mut();
    let result = (|| {
        check(av_hwdevice_ctx_init(hw_device)).context("D3D11 デバイスを初期化できません")?;
        frames = av_hwframe_ctx_alloc(hw_device);
        ensure!(!frames.is_null(), "av_hwframe_ctx_alloc");
        let ctx = (*frames).data.cast::<AVHWFramesContext>();
        (*ctx).format = AVPixelFormat::AV_PIX_FMT_D3D11;
        (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_BGRA;
        (*ctx).width = settings.width as i32;
        (*ctx).height = settings.height as i32;
        let d3d11 = (*ctx).hwctx.cast::<AVD3D11VAFramesContext>();
        (*d3d11).BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
        check(av_hwframe_ctx_init(frames)).context("フレームプールを作成できません")
    })();
    // frames が必要な参照を持つので、こちらの参照はもう要らない。
    av_buffer_unref(&mut hw_device);
    if let Err(e) = result {
        av_buffer_unref(&mut frames);
        return Err(e);
    }
    Ok(frames)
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

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::{
        Direct3D11::{D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT},
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    };

    use super::*;

    #[test]
    fn required_encoders_are_available() {
        for name in ["h264_nvenc", "libopus"] {
            assert!(ffmpeg_next::encoder::find_by_name(name).is_some(), "{name}");
        }
    }

    /// NVENC のある GPU が必要。
    #[test]
    fn encodes_each_frame_immediately_and_idr_on_request() {
        let settings = EncoderSettings {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 8_000_000,
        };
        let (device, _) = windows_capture::d3d11::create_d3d_device().unwrap();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: settings.width,
            Height: settings.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.unwrap();
        let texture = texture.unwrap();

        let mut encoder = VideoEncoder::new(&device, settings).unwrap();
        for i in 0..20 {
            let keyframe = i == 0 || i == 10;
            let data = encoder
                .encode(&texture, Duration::from_millis(i * 16), keyframe)
                .unwrap();
            assert_eq!(nal_types(&data).contains(&5), keyframe, "frame {i}");
            // IDR には SPS / PPS が付く。途中から受信しても復号できる。
            assert_eq!(nal_types(&data).contains(&7), keyframe, "frame {i}");
        }
    }

    fn nal_types(data: &[u8]) -> Vec<u8> {
        data.windows(4)
            .filter(|w| w[..3] == [0, 0, 1])
            .map(|w| w[3] & 0x1f)
            .collect()
    }
}
