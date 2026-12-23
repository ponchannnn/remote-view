// signaling サーバーへの接続。切れたら指数バックオフで再接続する。

import { PROTOCOL_VERSION, parseSignalingMessage } from '../protocol.js';

const MIN_BACKOFF_MS = 1000;
const MAX_BACKOFF_MS = 30_000;
// 再試行しても直らないエラー。設定の修正を待つ。
const FATAL_ERRORS = ['unauthorized', 'unsupported-version'];

export class SignalingClient {
  #config;
  #handlers;
  #socket = null;
  #retryTimer = null;
  #backoff = MIN_BACKOFF_MS;
  #closed = false;

  // handlers: onMessage(message), onStatus('connecting' | 'connected' | 'disconnected' | エラーコード)
  constructor(config, handlers) {
    this.#config = config;
    this.#handlers = handlers;
    this.#connect();
  }

  send(message) {
    if (this.#socket?.readyState === WebSocket.OPEN) {
      this.#socket.send(JSON.stringify(message));
    }
  }

  close() {
    this.#closed = true;
    clearTimeout(this.#retryTimer);
    this.#socket?.close();
  }

  #connect() {
    this.#handlers.onStatus('connecting');
    const socket = new WebSocket(this.#config.signalingUrl);
    this.#socket = socket;

    socket.onopen = () =>
      this.send({
        type: 'register',
        protocolVersion: PROTOCOL_VERSION,
        role: 'receiver',
        id: crypto.randomUUID(),
        token: this.#config.token,
      });
    socket.onmessage = ({ data }) => this.#receive(data);
    socket.onclose = () => {
      if (this.#closed) return;
      this.#handlers.onStatus('disconnected');
      this.#retryTimer = setTimeout(() => this.#connect(), this.#backoff);
      this.#backoff = Math.min(this.#backoff * 2, MAX_BACKOFF_MS);
    };
  }

  #receive(data) {
    if (this.#closed) return;
    let message;
    try {
      message = parseSignalingMessage(data);
    } catch (error) {
      console.warn('signaling:', error.message);
      return;
    }

    if (message.type === 'registered') {
      this.#backoff = MIN_BACKOFF_MS;
      this.#handlers.onStatus('connected');
    } else if (message.type === 'error' && FATAL_ERRORS.includes(message.code)) {
      this.close();
      this.#handlers.onStatus(message.code);
    } else {
      this.#handlers.onMessage(message);
    }
  }
}
