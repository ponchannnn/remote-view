//! 疎通確認用のテスト映像。Sprint 3 で実際の画面キャプチャに置き換える。
//!
//! 素材の生成方法：
//! ```sh
//! ffmpeg -f lavfi -i testsrc2=size=640x360:rate=30 -t 4 -c:v libx264 -profile:v baseline \
//!   -preset slow -tune zerolatency -crf 32 -g 30 \
//!   -x264-params "aud=1:sliced-threads=0:scenecut=0" -f h264 assets/test-pattern.h264
//! ```

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use bytes::Bytes;
use rtc::{media::Sample, rtp_transceiver::PayloadType};
use tokio::time::MissedTickBehavior;
use webrtc::media_stream::{track_local::static_sample::TrackLocalStaticSample, Track};

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 360;
pub const FPS: u32 = 30;
/// 素材のおおよそのビットレート(bps)。
pub const BITRATE: u32 = 530_000;

static VIDEO: &[u8] = include_bytes!("../assets/test-pattern.h264");
/// 素材はフレームごとに Access Unit Delimiter から始まる。
const DELIMITER: &[u8] = &[0, 0, 0, 1, 9];

pub async fn stream(track: Arc<TrackLocalStaticSample>, payload_type: PayloadType) -> Result<()> {
    let ssrc = *track.ssrcs().await.first().context("SSRC がありません")?;
    let duration = Duration::from_secs(1) / FPS;
    let mut ticker = tokio::time::interval(duration);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    for frame in frames(VIDEO).into_iter().cycle() {
        ticker.tick().await;
        let sample = Sample {
            data: Bytes::from_static(frame),
            duration,
            ..Sample::new(std::time::Instant::now())
        };
        track
            .sample_writer(ssrc, payload_type)
            .write_sample(&sample)
            .await?;
    }
    Ok(())
}

fn frames(video: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<_> = video
        .windows(DELIMITER.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == DELIMITER)
        .map(|(position, _)| position)
        .collect();
    starts.push(video.len());
    starts.windows(2).map(|w| &video[w[0]..w[1]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_every_frame() {
        let frames = frames(VIDEO);
        assert_eq!(frames.len(), 4 * FPS as usize);
        assert_eq!(frames.iter().map(|f| f.len()).sum::<usize>(), VIDEO.len());
    }
}
