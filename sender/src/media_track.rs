//! 符号化済みデータを、実際の時刻に基づく RTP タイムスタンプで送る。
//!
//! 画面は変化したときだけ届くため間隔が一定でない。固定の再生時間を仮定する
//! `TrackLocalStaticSample` では時刻がずれるので、パケット化を自前で行う。

use std::{sync::Arc, time::Instant};

use anyhow::Result;
use bytes::Bytes;
use rtc::{
    rtp::{
        packetizer::{new_packetizer, Packetizer},
        sequence::new_random_sequencer,
    },
    rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind,
    },
};
use webrtc::media_stream::{
    track_local::{static_rtp::TrackLocalStaticRTP, TrackLocal},
    MediaStreamTrack,
};

/// IP / UDP / SRTP のヘッダを足しても、一般的な経路の MTU に収まる大きさ。
const RTP_MTU: usize = 1200;

pub struct MediaTrack {
    track: Arc<TrackLocalStaticRTP>,
    packetizer: Box<dyn Packetizer>,
    clock_rate: u32,
    epoch: Instant,
    /// 最後に送ったデータの時刻（epoch からのクロック数）。
    position: u64,
}

impl MediaTrack {
    pub fn new(stream_id: &str, kind: RtpCodecKind, codec: RTCRtpCodec) -> Result<Self> {
        let ssrc = rand::random();
        let epoch = Instant::now();
        let clock_rate = codec.clock_rate;
        let packetizer = new_packetizer(
            epoch,
            RTP_MTU,
            0, // 合意後に write で指定する
            ssrc,
            codec.payloader()?,
            Box::new(new_random_sequencer()),
            clock_rate,
        );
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
                codec,
                ..Default::default()
            }],
        );
        Ok(Self {
            track: Arc::new(TrackLocalStaticRTP::new(track)),
            packetizer: Box::new(packetizer),
            clock_rate,
            epoch,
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
        let position = position.max(self.position);
        self.packetizer
            .skip_samples((position - self.position) as u32);
        self.position = position;

        for mut packet in self.packetizer.packetize(Instant::now(), data, 0)? {
            packet.header.payload_type = payload_type;
            self.track.write_rtp(packet).await?;
        }
        Ok(())
    }
}
