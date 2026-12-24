// 視聴1回分の PeerConnection。Offer を受け取って応答する。

import { CONTROL_CHANNEL_LABEL, parseControlMessage } from '../protocol.js';

const ICE_SERVERS = [{ urls: 'stun:stun.l.google.com:19302' }];

// Chromium は、受信側の SDP に stereo=1 がないと Opus をモノラルで復号する。
function requestStereo(sdp) {
  const payloadTypes = [...sdp.matchAll(/^a=rtpmap:(\d+) opus\//gim)].map(([, pt]) => pt);
  return sdp.replace(/^a=fmtp:(\d+) (.*)$/gm, (line, pt, params) =>
    payloadTypes.includes(pt) && !/(^|;)stereo=/.test(params) ? `${line};stereo=1` : line,
  );
}

export class ViewerSession {
  #pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });
  #sendSignal;
  #handlers;
  #control = null;
  #wasConnected = false;
  #closed = false;
  // SDP の適用前に candidate を追加すると失敗するため、届いた順に1つずつ処理する。
  #queue = Promise.resolve();

  // handlers: onStream(stream), onState(connectionState), onControlOpen(), onControl(message), onEnd()
  constructor(offer, sendSignal, handlers) {
    this.id = offer.sessionId;
    this.#sendSignal = sendSignal;
    this.#handlers = handlers;

    this.#pc.ontrack = ({ receiver, streams: [stream] }) => {
      // 遅延を最小にする。値は目標なので、揺らぎが大きければ Chromium が延ばす。
      receiver.jitterBufferTarget = 0;
      handlers.onStream(stream);
    };
    this.#pc.ondatachannel = ({ channel }) => {
      if (channel.label === CONTROL_CHANNEL_LABEL) this.#openControl(channel);
    };
    this.#pc.onicecandidate = ({ candidate }) => {
      if (candidate?.candidate) this.#sendCandidate(candidate);
    };
    this.#pc.onconnectionstatechange = () => {
      const state = this.#pc.connectionState;
      if (state === 'connected') this.#wasConnected = true;
      handlers.onState(state);
      if (state === 'failed') this.close();
    };

    this.#enqueue(async () => {
      await this.#pc.setRemoteDescription({ type: 'offer', sdp: offer.sdp });
      const answer = await this.#pc.createAnswer();
      await this.#pc.setLocalDescription({ type: 'answer', sdp: requestStereo(answer.sdp) });
      this.#sendSignal({
        type: 'answer',
        sessionId: this.id,
        sdp: this.#pc.localDescription.sdp,
      });
    }, () => this.close());
  }

  handleSignal(message) {
    if (message.type === 'ice-candidate') {
      this.#enqueue(() => this.#pc.addIceCandidate(message.candidate));
    } else if (message.type === 'session-closed' && !this.#wasConnected) {
      // 確立後は signaling の状態に左右されず、P2P が切れるまで視聴を続ける。
      this.close();
    }
  }

  sendControl(message) {
    if (this.#control?.readyState === 'open') this.#control.send(JSON.stringify(message));
  }

  getStats() {
    return this.#pc.getStats();
  }

  close() {
    if (this.#closed) return;
    this.#closed = true;
    if (!this.#wasConnected) this.#sendSignal({ type: 'session-closed', sessionId: this.id });
    this.#pc.close();
    this.#handlers.onEnd();
  }

  #openControl(channel) {
    this.#control = channel;
    channel.onopen = () => this.#handlers.onControlOpen();
    channel.onclose = () => this.close();
    channel.onmessage = ({ data }) => {
      try {
        this.#handlers.onControl(parseControlMessage(data));
      } catch (error) {
        console.warn('control:', error.message);
      }
    };
  }

  #sendCandidate(candidate) {
    // 値のないフィールドは送らない（docs/protocol.md）。
    const fields = Object.entries(candidate.toJSON()).filter(([, value]) => value !== null);
    this.#sendSignal({
      type: 'ice-candidate',
      sessionId: this.id,
      candidate: Object.fromEntries(fields),
    });
  }

  #enqueue(task, onError = () => {}) {
    this.#queue = this.#queue.then(async () => {
      if (this.#closed) return;
      try {
        await task();
      } catch (error) {
        if (this.#closed) return;
        console.warn('webrtc:', error.message);
        onError();
      }
    });
  }
}
