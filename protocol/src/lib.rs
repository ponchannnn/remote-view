//! `docs/protocol.md` の Rust 実装（sender と signaling で共有）。変更時は `receiver/src/protocol.js` と
//! `docs/protocol-examples.json` も揃えること。

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const CONTROL_CHANNEL_LABEL: &str = "control";

/// 音声ソースの予約値。これ以外は `AudioDevice::id`。
pub const AUDIO_OFF: &str = "off";
pub const AUDIO_DEFAULT: &str = "default";

/// シグナリング（WebSocket）のメッセージ。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SignalingMessage {
    Register {
        protocol_version: u32,
        role: Role,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        token: String,
    },
    Registered {
        id: String,
    },
    SenderList {
        senders: Vec<SenderInfo>,
    },
    ConnectRequest {
        sender_id: String,
        /// サーバーが中継時に付与する。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    Offer {
        session_id: String,
        sdp: String,
    },
    Answer {
        session_id: String,
        sdp: String,
    },
    IceCandidate {
        session_id: String,
        candidate: IceCandidateInit,
    },
    SessionClosed {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Error {
        code: ErrorCode,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
}

// token や SDP（IPアドレスを含む）がログに漏れないよう、Debug は種別だけを出す。
impl std::fmt::Debug for SignalingMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Register { .. } => "Register",
            Self::Registered { .. } => "Registered",
            Self::SenderList { .. } => "SenderList",
            Self::ConnectRequest { .. } => "ConnectRequest",
            Self::Offer { .. } => "Offer",
            Self::Answer { .. } => "Answer",
            Self::IceCandidate { .. } => "IceCandidate",
            Self::SessionClosed { .. } => "SessionClosed",
            Self::Error { .. } => "Error",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Sender,
    Receiver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidateInit {
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    // camelCase 変換だと sdpMlineIndex になってしまうため明示する。
    #[serde(
        rename = "sdpMLineIndex",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub sdp_mline_index: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username_fragment: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    Unauthorized,
    UnsupportedVersion,
    BadMessage,
    SenderNotFound,
    SessionNotFound,
}

/// 制御（DataChannel）のメッセージ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ControlMessage {
    /// 部分更新。`None` の項目は現状維持。
    SetConfig {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        monitor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<u32>,
        /// bps
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bitrate: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codec: Option<Codec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_audio: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mic: Option<String>,
    },
    ConfigState {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        monitor: String,
        width: u32,
        height: u32,
        fps: u32,
        /// bps
        bitrate: u32,
        codec: Codec,
        system_audio: String,
        mic: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    MonitorList {
        monitors: Vec<MonitorInfo>,
    },
    AudioDeviceList {
        outputs: Vec<AudioDevice>,
        inputs: Vec<AudioDevice>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    #[default]
    H264,
    Vp8,
    Vp9,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}
