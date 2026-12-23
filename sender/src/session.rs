//! 視聴1回分の PeerConnection。Offer の生成から切断までを受け持つ。

use std::{sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use remote_view_protocol::{IceCandidateInit, SignalingMessage, CONTROL_CHANNEL_LABEL};
use rtc::{
    interceptor::Registry,
    rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
        RtpCodecKind,
    },
};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};
use webrtc::{
    media_stream::{track_local::static_sample::TrackLocalStaticSample, MediaStreamTrack},
    peer_connection::{
        register_default_interceptors, MediaEngine, PeerConnection, PeerConnectionBuilder,
        PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceServer,
        RTCPeerConnectionIceEvent, RTCPeerConnectionState, RTCSessionDescription,
    },
};

use crate::{control, test_pattern};

const STUN_SERVER: &str = "stun:stun.l.google.com:19302";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// receiver がトラックを見分けるための MediaStream ID（docs/protocol.md 参照）。
const SCREEN_STREAM_ID: &str = "screen";

/// signaling から届くもの。
pub enum SessionInput {
    Answer(String),
    Candidate(IceCandidateInit),
    Closed,
}

/// PeerConnection から届くもの。
enum Event {
    Candidate(RTCIceCandidateInit),
    State(RTCPeerConnectionState),
}

struct Handler(mpsc::UnboundedSender<Event>);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        match event.candidate.to_json() {
            Ok(candidate) => {
                let _ = self.0.send(Event::Candidate(candidate));
            }
            Err(e) => tracing::warn!("ICE candidate を変換できません: {e}"),
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.0.send(Event::State(state));
    }
}

pub async fn run(
    session_id: String,
    signaling: mpsc::UnboundedSender<SignalingMessage>,
    inputs: mpsc::UnboundedReceiver<SessionInput>,
) {
    tracing::info!("session {session_id}: 開始");
    match serve(&session_id, signaling, inputs).await {
        Ok(()) => tracing::info!("session {session_id}: 終了"),
        Err(e) => tracing::warn!("session {session_id}: {e:#}"),
    }
}

async fn serve(
    session_id: &str,
    signaling: mpsc::UnboundedSender<SignalingMessage>,
    inputs: mpsc::UnboundedReceiver<SessionInput>,
) -> Result<()> {
    let codec = h264_codec();
    let mut media_engine = MediaEngine::default();
    media_engine.register_codec(codec.clone(), RtpCodecKind::Video)?;
    let registry = register_default_interceptors(Registry::new(), &mut media_engine)?;

    let (events_tx, events) = mpsc::unbounded_channel();
    let pc = PeerConnectionBuilder::new()
        .with_configuration(
            RTCConfigurationBuilder::new()
                .with_ice_servers(vec![RTCIceServer {
                    urls: vec![STUN_SERVER.to_owned()],
                    ..Default::default()
                }])
                .build(),
        )
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_handler(Arc::new(Handler(events_tx)))
        .with_udp_addrs(vec!["0.0.0.0:0", "[::]:0"])
        .build()
        .await
        .context("PeerConnection を作成できません")?;

    let result = drive(&pc, codec.rtp_codec, session_id, signaling, inputs, events).await;
    if let Err(e) = pc.close().await {
        tracing::warn!("session {session_id}: close: {e}");
    }
    result
}

async fn drive(
    pc: &impl PeerConnection,
    codec: RTCRtpCodec,
    session_id: &str,
    signaling: mpsc::UnboundedSender<SignalingMessage>,
    mut inputs: mpsc::UnboundedReceiver<SessionInput>,
    mut events: mpsc::UnboundedReceiver<Event>,
) -> Result<()> {
    let track = Arc::new(video_track(codec)?);
    let rtp_sender = pc.add_track(track.clone()).await?;
    let channel = pc.create_data_channel(CONTROL_CHANNEL_LABEL, None).await?;

    // どれか1つでも終われば視聴終了。JoinSet を破棄すると残りも止まる。
    let mut tasks = JoinSet::new();
    tasks.spawn(control::run(channel));

    let offer = pc.create_offer(None).await?;
    let sdp = offer.sdp.clone();
    pc.set_local_description(offer).await?;
    // candidate はこの後のループで送るので、必ず offer が先に届く。
    let _ = signaling.send(SignalingMessage::Offer {
        session_id: session_id.to_owned(),
        sdp,
    });

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut connected = false;
    loop {
        tokio::select! {
            // signaling が切れると None になるが、確立済みの P2P は続ける。
            Some(input) = inputs.recv() => match input {
                SessionInput::Answer(sdp) => {
                    pc.set_remote_description(RTCSessionDescription::answer(sdp)?).await?;
                }
                SessionInput::Candidate(candidate) => {
                    if let Err(e) = pc.add_ice_candidate(to_rtc(candidate)).await {
                        tracing::warn!("session {session_id}: ICE candidate を無視します: {e}");
                    }
                }
                SessionInput::Closed if !connected => return Ok(()),
                SessionInput::Closed => {}
            },
            Some(event) = events.recv() => match event {
                Event::Candidate(candidate) => {
                    let _ = signaling.send(SignalingMessage::IceCandidate {
                        session_id: session_id.to_owned(),
                        candidate: from_rtc(candidate),
                    });
                }
                Event::State(state) => {
                    tracing::info!("session {session_id}: {state}");
                    match state {
                        RTCPeerConnectionState::Connected if !connected => {
                            connected = true;
                            let payload_type = rtp_sender
                                .get_parameters()
                                .await?
                                .rtp_parameters
                                .codecs
                                .first()
                                .context("映像コーデックが合意されていません")?
                                .payload_type;
                            tasks.spawn(test_pattern::stream(track.clone(), payload_type));
                        }
                        RTCPeerConnectionState::Failed => bail!("P2P 接続に失敗しました"),
                        RTCPeerConnectionState::Closed => return Ok(()),
                        _ => {}
                    }
                }
            },
            Some(finished) = tasks.join_next() => return finished?,
            () = tokio::time::sleep_until(deadline), if !connected => {
                bail!("P2P 接続がタイムアウトしました");
            }
        }
    }
}

fn h264_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "video/H264".to_owned(),
            clock_rate: 90_000,
            channels: 0,
            // Constrained Baseline / level 3.1
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                .to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type: 102,
    }
}

fn video_track(codec: RTCRtpCodec) -> Result<TrackLocalStaticSample> {
    let encoding = RTCRtpEncodingParameters {
        rtp_coding_parameters: RTCRtpCodingParameters {
            ssrc: Some(rand::random()),
            ..Default::default()
        },
        codec,
        ..Default::default()
    };
    let track = MediaStreamTrack::new(
        SCREEN_STREAM_ID.to_owned(),
        "video".to_owned(),
        "video".to_owned(),
        RtpCodecKind::Video,
        vec![encoding],
    );
    Ok(TrackLocalStaticSample::new(
        std::time::Instant::now(),
        track,
    )?)
}

fn to_rtc(candidate: IceCandidateInit) -> RTCIceCandidateInit {
    RTCIceCandidateInit {
        candidate: candidate.candidate,
        sdp_mid: candidate.sdp_mid,
        sdp_mline_index: candidate.sdp_mline_index,
        username_fragment: candidate.username_fragment,
        url: None,
    }
}

fn from_rtc(candidate: RTCIceCandidateInit) -> IceCandidateInit {
    IceCandidateInit {
        candidate: candidate.candidate,
        sdp_mid: candidate.sdp_mid,
        sdp_mline_index: candidate.sdp_mline_index,
        username_fragment: candidate.username_fragment,
    }
}
