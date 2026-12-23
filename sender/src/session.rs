//! 視聴1回分の PeerConnection。Offer の生成から切断までを受け持つ。

use std::{sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use remote_view_protocol::{IceCandidateInit, SignalingMessage, CONTROL_CHANNEL_LABEL};
use rtc::{
    interceptor::{Registry, Slot},
    rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind},
};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};
use webrtc::peer_connection::{
    register_default_interceptors, MediaEngine, PeerConnection, PeerConnectionBuilder,
    PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceServer,
    RTCPeerConnectionIceEvent, RTCPeerConnectionState, RTCSessionDescription,
};
use webrtc::rtp_transceiver::RtpSender;
use windows_capture::monitor::Monitor;

use crate::{
    audio::{self, EncodedAudio, Source},
    control,
    keyframe_requests::KeyframeRequests,
    media_track::MediaTrack,
    video::{self, EncodedFrame, VideoControl, VideoSettings},
};

const STUN_SERVER: &str = "stun:stun.l.google.com:19302";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// receiver がトラックを見分けるための MediaStream ID（docs/protocol.md 参照）。
const SCREEN_STREAM_ID: &str = "screen";
const MIC_STREAM_ID: &str = "mic";

const DEFAULT_FPS: u32 = 60;
const DEFAULT_BITRATE: u32 = 12_000_000;
/// 送信待ちのフレーム数の上限。これを超える遅れは、溜めずに捨てる。
const FRAME_QUEUE_LEN: usize = 4;
const AUDIO_QUEUE_LEN: usize = 10;
/// ライブラリ標準の interceptor より後ろ。
const KEYFRAME_REQUESTS_SLOT: usize = 14_000;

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
    media_engine.register_codec(opus_codec(), RtpCodecKind::Audio)?;
    let video_control = VideoControl::default();
    let registry = register_default_interceptors(Registry::new(), &mut media_engine)?.with(
        Slot::from(KEYFRAME_REQUESTS_SLOT),
        KeyframeRequests::new(video_control.clone()),
    );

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

    let video = (codec.rtp_codec, video_control.clone());
    let result = drive(&pc, video, session_id, signaling, inputs, events).await;
    video_control.stop();
    if let Err(e) = pc.close().await {
        tracing::warn!("session {session_id}: close: {e}");
    }
    result
}

async fn drive(
    pc: &impl PeerConnection,
    (codec, video_control): (RTCRtpCodec, VideoControl),
    session_id: &str,
    signaling: mpsc::UnboundedSender<SignalingMessage>,
    mut inputs: mpsc::UnboundedReceiver<SessionInput>,
    mut events: mpsc::UnboundedReceiver<Event>,
) -> Result<()> {
    let settings = VideoSettings {
        monitor: Monitor::primary().context("モニタがありません")?,
        fps: DEFAULT_FPS,
        bitrate: DEFAULT_BITRATE,
    };
    let opus = opus_codec().rtp_codec;
    let video = add_track(pc, SCREEN_STREAM_ID, RtpCodecKind::Video, codec).await?;
    let system_audio = add_track(pc, SCREEN_STREAM_ID, RtpCodecKind::Audio, opus.clone()).await?;
    let mic = add_track(pc, MIC_STREAM_ID, RtpCodecKind::Audio, opus).await?;
    // 接続したら配信タスクへ渡す。残っている間はまだ接続していない。
    let mut tracks = Some((video, system_audio, mic));
    let channel = pc.create_data_channel(CONTROL_CHANNEL_LABEL, None).await?;

    // どれか1つでも終われば視聴終了。JoinSet を破棄すると残りも止まる。
    let mut tasks = JoinSet::new();
    tasks.spawn(control::run(channel, settings.clone()));

    let offer = pc.create_offer(None).await?;
    let sdp = offer.sdp.clone();
    pc.set_local_description(offer).await?;
    // candidate はこの後のループで送るので、必ず offer が先に届く。
    let _ = signaling.send(SignalingMessage::Offer {
        session_id: session_id.to_owned(),
        sdp,
    });

    let deadline = Instant::now() + CONNECT_TIMEOUT;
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
                SessionInput::Closed if tracks.is_some() => return Ok(()),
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
                        RTCPeerConnectionState::Connected => {
                            // 一時的な切断からの復帰では、配信は既に動いている。
                            let Some((video, system_audio, mic)) = tracks.take() else {
                                continue;
                            };
                            let (frames_tx, frames) = mpsc::channel(FRAME_QUEUE_LEN);
                            video::start(settings.clone(), video_control.clone(), frames_tx)?;
                            tasks.spawn(send_video(video, frames));
                            for (source, track) in
                                [(Source::System, system_audio), (Source::Mic, mic)]
                            {
                                let (audio_tx, audio) = mpsc::channel(AUDIO_QUEUE_LEN);
                                audio::start(source, audio_tx)?;
                                tasks.spawn(send_audio(track, audio));
                            }
                        }
                        RTCPeerConnectionState::Failed => bail!("P2P 接続に失敗しました"),
                        RTCPeerConnectionState::Closed => return Ok(()),
                        _ => {}
                    }
                }
            },
            Some(finished) = tasks.join_next() => return finished?,
            () = tokio::time::sleep_until(deadline), if tracks.is_some() => {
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
            // High / level 5.2（4K 60fps まで）
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640034"
                .to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type: 102,
    }
}

fn opus_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "audio/opus".to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;stereo=1;sprop-stereo=1".to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type: 111,
    }
}

/// PeerConnection に追加済みのトラック。
struct OutgoingTrack {
    media: MediaTrack,
    rtp_sender: Arc<dyn RtpSender>,
}

impl OutgoingTrack {
    /// 合意されたペイロードタイプ。接続後に呼ぶ。
    async fn payload_type(&self) -> Result<u8> {
        let parameters = self.rtp_sender.get_parameters().await?;
        let codec = parameters.rtp_parameters.codecs.first();
        Ok(codec
            .context("コーデックが合意されていません")?
            .payload_type)
    }
}

async fn add_track(
    pc: &impl PeerConnection,
    stream_id: &str,
    kind: RtpCodecKind,
    codec: RTCRtpCodec,
) -> Result<OutgoingTrack> {
    let media = MediaTrack::new(stream_id, kind, codec)?;
    let rtp_sender = pc.add_track(media.local()).await?;
    Ok(OutgoingTrack { media, rtp_sender })
}

/// エンコード済みフレームを送る。キャプチャが止まるとエラーで終わる。
async fn send_video(
    mut track: OutgoingTrack,
    mut frames: mpsc::Receiver<EncodedFrame>,
) -> Result<()> {
    let payload_type = track.payload_type().await?;
    while let Some(frame) = frames.recv().await {
        track
            .media
            .write(&frame.data, frame.captured_at, payload_type)
            .await?;
    }
    bail!("画面の配信が止まりました")
}

/// 音声を送る。音声だけが止まっても、映像の視聴は続ける。
async fn send_audio(
    mut track: OutgoingTrack,
    mut audio: mpsc::Receiver<EncodedAudio>,
) -> Result<()> {
    let payload_type = track.payload_type().await?;
    while let Some(chunk) = audio.recv().await {
        track
            .media
            .write(&chunk.data, chunk.captured_at, payload_type)
            .await?;
    }
    std::future::pending().await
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
