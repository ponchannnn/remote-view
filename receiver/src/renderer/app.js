import { SignalingClient } from './signaling.js';
import { ViewerSession } from './viewer-session.js';

// docs/protocol.md「メディアトラック」
const MIC_STREAM_ID = 'mic';
const OFFER_TIMEOUT_MS = 15_000;
const SIGNALING_STATUS = {
  connecting: 'サーバーに接続しています…',
  connected: 'サーバーに接続済み',
  disconnected: 'サーバーから切断されました。再接続します…',
  unauthorized: 'token が正しくありません。設定を確認してください',
  'unsupported-version': 'サーバーとバージョンが合いません。更新してください',
};
const P2P_STATUS = {
  new: '接続しています…',
  connecting: '接続しています…',
  connected: '視聴中',
  disconnected: '通信が途切れています…',
  failed: '接続できませんでした',
  closed: '終了しました',
};

const $ = (id) => document.getElementById(id);

let signaling = null;
let session = null;
let offerTimer = null;
let lastRequest = null;

function showView(id) {
  for (const view of document.querySelectorAll('main > section')) {
    view.hidden = view.id !== id;
  }
}

function showNotice(text) {
  $('notice').textContent = text;
}

// ── 設定 ──

async function openSettings() {
  const config = await window.configStore.load();
  $('signaling-url').value = config?.signalingUrl ?? '';
  $('token').value = config?.token ?? '';
  showView('settings');
}

$('settings').addEventListener('submit', async (event) => {
  event.preventDefault();
  const config = { signalingUrl: $('signaling-url').value.trim(), token: $('token').value.trim() };
  await window.configStore.save(config);
  start(config);
});

$('open-settings').addEventListener('click', openSettings);

// ── signaling ──

function start(config) {
  signaling?.close();
  renderSenders([]);
  showNotice('');
  showView('senders');
  signaling = new SignalingClient(config, {
    onStatus: (status) => {
      $('signaling-status').textContent = SIGNALING_STATUS[status];
      if (status !== 'connected') renderSenders([]);
    },
    onMessage: handleSignal,
  });
}

function handleSignal(message) {
  switch (message.type) {
    case 'sender-list':
      renderSenders(message.senders);
      break;
    case 'offer':
      if (offerTimer !== null) startSession(message);
      else signaling.send({ type: 'session-closed', sessionId: message.sessionId });
      break;
    case 'error':
      console.warn('signaling:', message.code, message.message);
      if (offerTimer !== null) cancelRequest('接続できませんでした');
      break;
    default:
      if (message.sessionId === session?.id) session?.handleSignal(message);
  }
}

function renderSenders(senders) {
  const items = senders.map(({ id, name }) => {
    const button = document.createElement('button');
    button.textContent = name ?? id;
    button.addEventListener('click', () => requestSession(id));
    const item = document.createElement('li');
    item.append(button);
    return item;
  });
  $('sender-list').replaceChildren(...items);
  $('no-senders').hidden = senders.length > 0;
}

// ── 視聴 ──

function requestSession(senderId) {
  showNotice('');
  $('p2p-status').textContent = P2P_STATUS.new;
  showView('viewer');
  clearTimeout(offerTimer);
  offerTimer = setTimeout(() => cancelRequest('送信側が応答しません'), OFFER_TIMEOUT_MS);
  signaling.send({ type: 'connect-request', senderId });
}

function cancelRequest(reason) {
  clearTimeout(offerTimer);
  offerTimer = null;
  showNotice(reason);
  showView('senders');
}

function startSession(offer) {
  clearTimeout(offerTimer);
  offerTimer = null;
  let lastState = 'new';
  session = new ViewerSession(offer, (message) => signaling.send(message), {
    onStream: (stream) => {
      $(stream.id === MIC_STREAM_ID ? 'mic' : 'video').srcObject = stream;
    },
    onState: (state) => {
      lastState = state;
      $('p2p-status').textContent = P2P_STATUS[state];
    },
    onControlOpen: () => {
      $('ping').disabled = false;
    },
    onControl: handleControl,
    onEnd: () => {
      session = null;
      lastRequest = null;
      $('video').srcObject = null;
      $('mic').srcObject = null;
      $('ping').disabled = true;
      $('control-status').textContent = '';
      showNotice(lastState === 'failed' ? P2P_STATUS.failed : P2P_STATUS.closed);
      showView('senders');
    },
  });
}

function handleControl(message) {
  if (message.type !== 'config-state') return;
  const { width, height, fps, codec, requestId } = message;
  let text = `${width}×${height} ${fps}fps ${codec}`;
  if (requestId && requestId === lastRequest?.id) {
    text += `（応答 ${Math.round(performance.now() - lastRequest.sentAt)}ms）`;
  }
  $('control-status').textContent = text;
}

$('stop').addEventListener('click', () => {
  if (session) session.close();
  else cancelRequest('');
});

// 変更なしの set-config を送り、制御チャネルの往復を確認する。
$('ping').addEventListener('click', () => {
  lastRequest = { id: crypto.randomUUID(), sentAt: performance.now() };
  session?.sendControl({ type: 'set-config', requestId: lastRequest.id });
});

// ウィンドウを閉じたとき、sender がタイムアウトを待たずに終われるようにする。
window.addEventListener('pagehide', () => session?.close());

const config = await window.configStore.load();
if (config) start(config);
else await openSettings();
