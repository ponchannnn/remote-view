//! 符号化済みデータを、実際の時刻に基づく RTP タイムスタンプで送る。
//!
//! 画面は変化したときだけ届くため間隔が一定でない。固定の再生時間を仮定する
//! `TrackLocalStaticSample` では時刻がずれるので、パケット化を自前で行う。
//! 合意済みのコーデックなら、途中で切り替えても同じストリームとして続く。

use std::{sync::Arc, time::Instant};

use anyhow::{Context, Result};
use bytes::{Bytes, BytesMut};
use rtc::{
    rtp::{header::Header, packetizer::Payloader, Packet},
    rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
        RtpCodecKind,
    },
    shared::error::Result as RtcResult,
};
use webrtc::media_stream::{
    track_local::{static_rtp::TrackLocalStaticRTP, TrackLocal},
    MediaStreamTrack,
};

/// RTP ペイロードの上限。各種ヘッダを足しても、一般的な経路の MTU に収まる大きさ。
const MAX_PAYLOAD: usize = 1188;

pub struct MediaTrack {
    track: Arc<TrackLocalStaticRTP>,
    /// (ペイロードタイプ, 分割方法)
    payloaders: Vec<(u8, Box<dyn Payloader>)>,
    ssrc: u32,
    clock_rate: u32,
    sequence_number: u16,
    epoch: Instant,
    first_timestamp: u32,
    /// 最後に送ったデータの時刻（epoch からのクロック数）。
    position: u64,
}

impl MediaTrack {
    /// `codecs` のクロックレートはすべて同じであること。
    pub fn new(
        stream_id: &str,
        kind: RtpCodecKind,
        codecs: &[RTCRtpCodecParameters],
    ) -> Result<Self> {
        let ssrc = rand::random();
        let first = &codecs.first().context("コーデックがありません")?.rtp_codec;
        let payloaders = codecs
            .iter()
            .map(|codec| Ok((codec.payload_type, payloader(&codec.rtp_codec)?)))
            .collect::<Result<_>>()?;
        let track = MediaStreamTrack::new(
            stream_id.to_owned(),
            format!("{stream_id}-{kind}"),
            stream_id.to_owned(),
            kind,
            vec![RTCRtpEncodingParameters {
                rtp_coding_parameters: RTCRtpCodingParameters {
                    ssrc: Some(ssrc),
                    ..Default::default()
                },
                codec: first.clone(),
                ..Default::default()
            }],
        );
        Ok(Self {
            track: Arc::new(TrackLocalStaticRTP::new(track)),
            payloaders,
            ssrc,
            clock_rate: first.clock_rate,
            sequence_number: rand::random(),
            epoch: Instant::now(),
            first_timestamp: rand::random(),
            position: 0,
        })
    }

    /// PeerConnection に追加するトラック。
    pub fn local(&self) -> Arc<dyn TrackLocal> {
        self.track.clone()
    }

    pub async fn write(&mut self, data: &Bytes, at: Instant, payload_type: u8) -> Result<()> {
        let elapsed = at.saturating_duration_since(self.epoch);
        let position = (elapsed.as_micros() * u128::from(self.clock_rate) / 1_000_000) as u64;
        // 時刻は決して戻さない。
        self.position = self.position.max(position);
        let timestamp = self.first_timestamp.wrapping_add(self.position as u32);

        let (_, payloader) = self
            .payloaders
            .iter_mut()
            .find(|(candidate, _)| *candidate == payload_type)
            .context("未登録のペイロードタイプです")?;
        let payloads = payloader.payload(MAX_PAYLOAD, data)?;
        let last = payloads.len().saturating_sub(1);
        for (i, payload) in payloads.into_iter().enumerate() {
            let header = Header {
                version: 2,
                marker: i == last,
                payload_type,
                sequence_number: self.sequence_number,
                timestamp,
                ssrc: self.ssrc,
                ..Default::default()
            };
            self.sequence_number = self.sequence_number.wrapping_add(1);
            self.track.write_rtp(Packet { header, payload }).await?;
        }
        Ok(())
    }
}

fn payloader(codec: &RTCRtpCodec) -> Result<Box<dyn Payloader>> {
    let payloader = codec.payloader()?;
    Ok(if codec.mime_type.eq_ignore_ascii_case("video/VP9") {
        Box::new(Vp9Payloader(payloader))
    } else {
        payloader
    })
}

/// ライブラリの VP9 は、すべてのフレームを「他を参照しない」と記述する。そのままだと受信側が
/// 全部をキーフレームとみなし、欠落しても復号を続けてしまうため、記述子を直す。
#[derive(Clone, Debug)]
struct Vp9Payloader(Box<dyn Payloader>);

impl Payloader for Vp9Payloader {
    fn payload(&mut self, mtu: usize, frame: &Bytes) -> RtcResult<Vec<Bytes>> {
        /// 前のフレームを参照する。
        const P: u8 = 0x40;
        /// 参照先を個別に列挙する。使わないので、常に直前のフレームへの参照になる。
        const F: u8 = 0x10;

        // 先頭は frame_marker(2) profile(2) show_existing_frame(1) frame_type(1)。1 が差分。
        let is_delta = frame.first().is_some_and(|byte| byte & 0b100 != 0);
        let mut payloads = self.0.payload(mtu, frame)?;
        for payload in &mut payloads {
            let mut bytes = BytesMut::from(std::mem::take(payload));
            bytes[0] &= !F;
            if is_delta {
                bytes[0] |= P;
            }
            *payload = bytes.freeze();
        }
        Ok(payloads)
    }

    fn clone_to(&self) -> Box<dyn Payloader> {
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use rtc::rtp::codec::vp9;

    use super::*;

    #[test]
    fn vp9_descriptor_marks_delta_frames() {
        let mut payloader = Vp9Payloader(Box::<vp9::Vp9Payloader>::default());
        for (header, expected) in [(0x82, 0x80), (0x86, 0xC0)] {
            let mut frame = vec![7; 3000];
            frame[0] = header;
            let payloads = payloader.payload(1000, &frame.clone().into()).unwrap();
            // 開始 (B) と終了 (E) の印を除いて比べる。
            assert!(payloads.iter().all(|p| p[0] & !0x0C == expected));
            assert_eq!(payloads[0][0] & 0x08, 0x08);
            assert_eq!(payloads.last().unwrap()[0] & 0x04, 0x04);
            let body: Vec<_> = payloads.iter().flat_map(|p| &p[3..]).copied().collect();
            assert_eq!(body, frame);
        }
    }
}
