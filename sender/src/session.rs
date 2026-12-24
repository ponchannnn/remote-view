//! 視聴1回分の PeerConnection。Offer の生成から切断までを受け持つ。

use std::{sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use remote_view_protocol::{
    Codec, IceCandidateInit, SignalingMessage, AUDIO_DEFAULT, AUDIO_OFF, CONTROL_CHANNEL_LABEL,
};
use rtc::{
    interceptor::{Registry, Slot},
    rtp_transceiver::rtp_sender::{RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::Instant,
};
use webrtc::peer_connection::{
    register_default_interceptors, MediaEngine, PeerConnection, PeerConnectionBuilder,
    PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceServer,
    RTCPeerConnectionIceEvent, RTCPeerConnectionState, RTCSessionDescription,
};

use crate::{
    audio::{self, EncodedAudio, Source},
    bandwidth,
    control::{self, AudioSelection},
    keyframe_requests::KeyframeRequests,
    media_track::MediaTrack,
    monitors,
    update::Viewing,
    video::{self, EncodedFrame, VideoControl, VideoSettings, VideoState},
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
    let _viewing = Viewing::start();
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
    let mut media_engine = MediaEngine::default();
    for codec in VIDEO_CODECS {
        media_engine.register_codec(codec_parameters(codec), RtpCodecKind::Video)?;
    }
    media_engine.register_codec(opus_parameters(), RtpCodecKind::Audio)?;

    let video = default_video()?;
    let registry = register_default_interceptors(Registry::new(), &mut media_engine)?;
    let registry = bandwidth::configure(registry, video.clone()).with(
        Slot::from(KEYFRAME_REQUESTS_SLOT),
        KeyframeRequests::new(video.clone()),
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

    let result = drive(&pc, &video, session_id, signaling, inputs, events).await;
    video.stop();
    if let Err(e) = pc.close().await {
        tracing::warn!("session {session_id}: close: {e}");
    }
    result
}

/// メインのモニタを、そのままの大きさで送る。
fn default_video() -> Result<VideoControl> {
    let monitor = monitors::list()?
        .into_iter()
        .find(|monitor| monitor.primary)
        .context("モニタがありません")?;
    let settings = VideoSettings {
        monitor: monitor.id.clone(),
        size: None,
        fps: DEFAULT_FPS,
        bitrate: DEFAULT_BITRATE,
        codec: Codec::default(),
    };
    let state = VideoState {
        monitor: monitor.id,
        size: (monitor.width, monitor.height),
        fps: settings.fps,
        bitrate: settings.bitrate,
        codec: settings.codec,
    };
    Ok(VideoControl::new(settings, state))
}

async fn drive(
    pc: &impl PeerConnection,
    video: &VideoControl,
    session_id: &str,
    signaling: mpsc::UnboundedSender<SignalingMessage>,
    mut inputs: mpsc::UnboundedReceiver<SessionInput>,
    mut events: mpsc::UnboundedReceiver<Event>,
) -> Result<()> {
    let video_codecs = VIDEO_CODECS.map(codec_parameters);
    let opus = [opus_parameters()];
    let video_track = MediaTrack::new(SCREEN_STREAM_ID, RtpCodecKind::Video, &video_codecs)?;
    let system_track = MediaTrack::new(SCREEN_STREAM_ID, RtpCodecKind::Audio, &opus)?;
    let mic_track = MediaTrack::new(MIC_STREAM_ID, RtpCodecKind::Audio, &opus)?;
    // 指定しないと、トラックの最初の1種類しか offer に載らない。
    pc.add_transceiver_from_track(video_track.local(), None)
        .await?
        .set_codec_preferences(video_codecs.to_vec())
        .await?;
    pc.add_track(system_track.local()).await?;
    pc.add_track(mic_track.local()).await?;
    // 接続したら配信タスクへ渡す。残っている間はまだ接続していない。
    let mut tracks = Some((video_track, system_track, mic_track));

    let (system, system_selection) = watch::channel(AUDIO_DEFAULT.to_owned());
    // マイクは、receiver で選ばれるまで開かない。
    let (mic, mic_selection) = watch::channel(AUDIO_OFF.to_owned());
    let channel = pc.create_data_channel(CONTROL_CHANNEL_LABEL, None).await?;

    // どれか1つでも終われば視聴終了。JoinSet を破棄すると残りも止まる。
    let mut tasks = JoinSet::new();
    let audio_selection = AudioSelection { system, mic };
    tasks.spawn(control::run(channel, video.clone(), audio_selection));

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
                            let Some((video_track, system_track, mic_track)) = tracks.take()
                            else {
                                continue;
                            };
                            let (frames_tx, frames) = mpsc::channel(FRAME_QUEUE_LEN);
                            video::start(video.clone(), frames_tx)?;
                            tasks.spawn(send_video(video_track, frames));
                            for (source, selection, track) in [
                                (Source::System, system_selection.clone(), system_track),
                                (Source::Mic, mic_selection.clone(), mic_track),
                            ] {
                                let (audio_tx, audio) = mpsc::channel(AUDIO_QUEUE_LEN);
                                audio::start(source, selection, audio_tx)?;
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

/// 最初にすべて合意しておき、視聴中はペイロードタイプの切替だけでコーデックを変える。
const VIDEO_CODECS: [Codec; 3] = [Codec::H264, Codec::Vp8, Codec::Vp9];
const OPUS_PAYLOAD_TYPE: u8 = 111;

fn payload_type(codec: Codec) -> u8 {
    match codec {
        Codec::H264 => 102,
        Codec::Vp8 => 96,
        Codec::Vp9 => 98,
    }
}

fn codec_parameters(codec: Codec) -> RTCRtpCodecParameters {
    let (mime_type, sdp_fmtp_line) = match codec {
        // High / level 5.2（4K 60fps まで）
        Codec::H264 => (
            "video/H264",
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640034",
        ),
        Codec::Vp8 => ("video/VP8", ""),
        Codec::Vp9 => ("video/VP9", "profile-id=0"),
    };
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: mime_type.to_owned(),
            clock_rate: 90_000,
            channels: 0,
            sdp_fmtp_line: sdp_fmtp_line.to_owned(),
            rtcp_feedback: video_feedback(),
        },
        payload_type: payload_type(codec),
    }
}

/// 損失と混雑の報告を受け取るための指定。`set_codec_preferences` に渡した内容がそのまま offer に
/// なるので、ここに書かないと、失われたパケットが再送されない。
fn video_feedback() -> Vec<RTCPFeedback> {
    [
        ("nack", ""),
        ("nack", "pli"),
        ("ccm", "fir"),
        ("transport-cc", ""),
    ]
    .map(|(typ, parameter)| RTCPFeedback {
        typ: typ.to_owned(),
        parameter: parameter.to_owned(),
    })
    .to_vec()
}

fn opus_parameters() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "audio/opus".to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;stereo=1;sprop-stereo=1".to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type: OPUS_PAYLOAD_TYPE,
    }
}

async fn send_video(mut track: MediaTrack, mut frames: mpsc::Receiver<EncodedFrame>) -> Result<()> {
    while let Some(frame) = frames.recv().await {
        track
            .write(&frame.data, frame.captured_at, payload_type(frame.codec))
            .await?;
    }
    bail!("画面の配信が止まりました")
}

/// 音声だけが止まっても、映像の視聴は続ける。
async fn send_audio(mut track: MediaTrack, mut audio: mpsc::Receiver<EncodedAudio>) -> Result<()> {
    while let Some(chunk) = audio.recv().await {
        track
            .write(&chunk.data, chunk.captured_at, OPUS_PAYLOAD_TYPE)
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
