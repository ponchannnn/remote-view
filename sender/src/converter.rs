//! GPU 上での拡大縮小と色変換（D3D11 Video Processor）。

use std::mem::ManuallyDrop;

use anyhow::{Context, Result};
use windows::{
    core::Interface,
    Win32::Graphics::{
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT, DXGI_RATIONAL, DXGI_SAMPLE_DESC},
    },
};

pub type Size = (u32, u32);

pub struct Converter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Converter {
    pub fn new(device: &ID3D11Device, input: Size, output: Size) -> Result<Self> {
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: 引数はすべて有効な参照で、呼び出しの間だけ使われる。
        unsafe {
            let context: ID3D11VideoContext = device.GetImmediateContext()?.cast()?;
            let device: ID3D11VideoDevice = device.cast()?;
            let enumerator = device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = device.CreateVideoProcessor(&enumerator, 0)?;
            // ドライバ独自の画質補正をかけない。
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // 入力はフルレンジの RGB。出力が YUV なら BT.601 のリミテッドレンジ、RGB ならフルレンジ。
            context.VideoProcessorSetStreamColorSpace(&processor, 0, &color_space(0));
            context.VideoProcessorSetOutputColorSpace(&processor, &color_space(1));
            Ok(Self {
                device,
                context,
                enumerator,
                processor,
            })
        }
    }

    pub fn convert(&self, input: &ID3D11Texture2D, output: &ID3D11Texture2D) -> Result<()> {
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        // SAFETY: ビューは Blt が終わるまで生きている。stream が持つ参照は最後に手動で解放する。
        unsafe {
            let mut input_view = None;
            self.device.CreateVideoProcessorInputView(
                input,
                &self.enumerator,
                &input_desc,
                Some(&mut input_view),
            )?;
            let mut output_view = None;
            self.device.CreateVideoProcessorOutputView(
                output,
                &self.enumerator,
                &output_desc,
                Some(&mut output_view),
            )?;
            let output_view = output_view.context("出力ビューがありません")?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input_view),
                ..Default::default()
            };
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                &output_view,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result.context("GPU での変換に失敗しました")
        }
    }
}

/// D3D11_VIDEO_PROCESSOR_COLOR_SPACE のビット列。
/// bit 1: RGB のレンジ (0 = フル) / bit 2: 行列 (0 = BT.601) / bit 4-5: YUV のレンジ (1 = 16-235)
fn color_space(nominal_range: u32) -> D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
        _bitfield: nominal_range << 4,
    }
}

pub fn create_texture(
    device: &ID3D11Device,
    (width, height): Size,
    format: DXGI_FORMAT,
    usage: D3D11_USAGE,
) -> Result<ID3D11Texture2D> {
    let (bind, cpu_access) = if usage == D3D11_USAGE_STAGING {
        (0, D3D11_CPU_ACCESS_READ.0)
    } else {
        (D3D11_BIND_RENDER_TARGET.0, 0)
    };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind as u32,
        CPUAccessFlags: cpu_access as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.context("CreateTexture2D")
}
