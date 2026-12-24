import { parseConnectionCode } from './connection-code.js';
import { compareTotals, formatStats, readTotals } from './link-stats.js';
import { StreamSettings } from './stream-settings.js';
import { SignalingClient } from './signaling.js';
import { ViewerSession } from './viewer-session.js';

// docs/protocol.md「メディアトラック」
const MIC_STREAM_ID = 'mic';
const OFFER_TIMEOUT_MS = 15_000;
const STATS_INTERVAL_MS = 1000;
const UPDATE_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
const SIGNALING_STATUS = {
  connecting: 'サーバーに接続しています…',
  connected: 'サーバーに接続済み',
  disconnected: 'サーバーから切断されました。再接続します…',
  unauthorized: 'token が正しくありません。設定を確認してください',
  'unsupported-version': 'サーバーとバージョンが合いません。このアプリか RPi のサーバーを更新してください',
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
  $('connection-code').value = '';
  $('connection-error').textContent = '';
  // 設定済みなら、今の値が見えるようにする。
  $('manual-connection').open = config !== null;
  showView('settings');
}

/** 接続コードがあれば、直接入力した値より優先する。 */
async function readConnection() {
  const code = $('connection-code').value;
  if (code.trim()) return parseConnectionCode(code);
  const signalingUrl = $('signaling-url').value.trim();
  const token = $('token').value.trim();
  if (!signalingUrl && !token) throw new Error('接続コードを貼り付けてください');
  if (!/^wss?:\/\/./.test(signalingUrl)) throw new Error('サーバーのURLは wss:// で始めてください');
  if (!token) throw new Error('token を入力してください');
  return { signalingUrl, token };
}

$('settings').addEventListener('submit', async (event) => {
  event.preventDefault();
  let config;
  try {
    config = await readConnection();
  } catch (e) {
    $('connection-error').textContent = e.message;
    return;
  }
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
      $('toggle-settings').disabled = false;
    },
    onControl: (message) => {
      streamSettings.receive(message);
      if (message.type === 'config-state') {
        const { width, height, fps, codec } = message;
        $('control-status').textContent = `${width}×${height} ${fps}fps ${codec}`;
      }
    },
    onEnd: () => {
      session = null;
      $('video').srcObject = null;
      $('mic').srcObject = null;
      streamSettings.reset();
      $('toggle-settings').disabled = true;
      toggleStreamSettings(false);
      $('control-status').textContent = '';
      $('link-status').textContent = '';
      showNotice(lastState === 'failed' ? P2P_STATUS.failed : P2P_STATUS.closed);
      showView('senders');
    },
  });
}

let lastTotals = null;

async function updateLinkStatus() {
  const current = session;
  const totals = current ? readTotals(await current.getStats()) : null;
  if (current !== session) return; // 待っている間に視聴が終わった。
  const stats = totals && lastTotals && compareTotals(lastTotals, totals);
  lastTotals = totals;
  if (stats) $('link-status').textContent = formatStats(stats);
}

setInterval(updateLinkStatus, STATS_INTERVAL_MS);

const streamSettings = new StreamSettings({
  form: $('stream-settings'),
  errorOutput: $('settings-error'),
  systemPlayer: $('video'),
  micPlayer: $('mic'),
  send: (message) => session?.sendControl(message),
});

function toggleStreamSettings(open) {
  $('stream-settings').hidden = !open;
  $('toggle-settings').setAttribute('aria-expanded', String(open));
}

$('toggle-settings').addEventListener('click', () => {
  toggleStreamSettings($('stream-settings').hidden);
});

$('stop').addEventListener('click', () => {
  if (session) session.close();
  else cancelRequest('');
});

// ── 更新 ──

async function checkForUpdate() {
  // 確認できなくても視聴には影響しないので、次の機会に任せる。
  const version = await window.updates.check().catch((e) => console.warn('update:', e.message));
  if (!version) return;
  $('update-status').textContent = `新しい版（v${version}）があります`;
  $('update').hidden = false;
}

$('install-update').addEventListener('click', async () => {
  $('install-update').disabled = true;
  $('update-status').textContent = '更新しています。終わると自動で開き直します…';
  try {
    await window.updates.install();
  } catch (e) {
    console.warn('update:', e.message);
    $('update-status').textContent = '更新できませんでした。時間をおいて試してください';
    $('install-update').disabled = false;
  }
});

setInterval(() => {
  if (!$('install-update').disabled) checkForUpdate();
}, UPDATE_CHECK_INTERVAL_MS);
checkForUpdate();

// ウィンドウを閉じたとき、sender がタイムアウトを待たずに終われるようにする。
window.addEventListener('pagehide', () => session?.close());

const config = await window.configStore.load();
if (config) start(config);
else await openSettings();
