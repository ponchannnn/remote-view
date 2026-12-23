// docs/protocol.md の手動ミラー。変更時は protocol/src/lib.rs と
// docs/protocol-examples.json も揃えること。

export const PROTOCOL_VERSION = 1;
export const CONTROL_CHANNEL_LABEL = 'control';

// 音声ソースの予約値。これ以外は audio-device-list の id。
export const AUDIO_OFF = 'off';
export const AUDIO_DEFAULT = 'default';

export const ROLES = ['sender', 'receiver'];
export const CODECS = ['h264', 'vp8', 'vp9'];
export const ERROR_CODES = [
  'unauthorized',
  'unsupported-version',
  'bad-message',
  'sender-not-found',
  'session-not-found',
];

// 型チェッカー。値が正しければ true を返す。
const string = (v) => typeof v === 'string';
const boolean = (v) => typeof v === 'boolean';
const uint = (v) => Number.isInteger(v) && v >= 0;
const oneOf = (values) => (v) => values.includes(v);
const optional = (check) => (v) => v === undefined || check(v);
const arrayOf = (check) => (v) => Array.isArray(v) && v.every(check);
const object = (fields) => (v) =>
  typeof v === 'object' &&
  v !== null &&
  !Array.isArray(v) &&
  Object.entries(fields).every(([name, check]) => check(v[name]));

export const SIGNALING_MESSAGES = {
  register: {
    protocolVersion: uint,
    role: oneOf(ROLES),
    id: string,
    name: optional(string),
    token: string,
  },
  registered: { id: string },
  'sender-list': { senders: arrayOf(object({ id: string, name: optional(string) })) },
  'connect-request': { senderId: string, sessionId: optional(string) },
  offer: { sessionId: string, sdp: string },
  answer: { sessionId: string, sdp: string },
  'ice-candidate': {
    sessionId: string,
    candidate: object({
      candidate: string,
      sdpMid: optional(string),
      sdpMLineIndex: optional(uint),
      usernameFragment: optional(string),
    }),
  },
  'session-closed': { sessionId: string, reason: optional(string) },
  error: { code: oneOf(ERROR_CODES), message: string, sessionId: optional(string) },
};

const audioDevice = object({ id: string, name: string, default: boolean });

export const CONTROL_MESSAGES = {
  'set-config': {
    requestId: string,
    monitor: optional(string),
    width: optional(uint),
    height: optional(uint),
    fps: optional(uint),
    bitrate: optional(uint), // bps
    codec: optional(oneOf(CODECS)),
    systemAudio: optional(string),
    mic: optional(string),
  },
  'config-state': {
    requestId: optional(string),
    monitor: string,
    width: uint,
    height: uint,
    fps: uint,
    bitrate: uint, // bps
    codec: oneOf(CODECS),
    systemAudio: string,
    mic: string,
    error: optional(string),
  },
  'audio-device-list': { outputs: arrayOf(audioDevice), inputs: arrayOf(audioDevice) },
  'monitor-list': {
    monitors: arrayOf(
      object({ id: string, name: string, width: uint, height: uint, primary: boolean }),
    ),
  },
};

function parse(schemas, text) {
  const message = JSON.parse(text);
  const type = message?.type;
  if (!Object.hasOwn(schemas, type)) {
    throw new Error(`unknown message type: ${type}`);
  }
  for (const [name, check] of Object.entries(schemas[type])) {
    if (!check(message[name])) {
      throw new Error(`invalid field: ${type}.${name}`);
    }
  }
  return message;
}

// 不正なメッセージなら例外を投げる。
export const parseSignalingMessage = (text) => parse(SIGNALING_MESSAGES, text);
export const parseControlMessage = (text) => parse(CONTROL_MESSAGES, text);
