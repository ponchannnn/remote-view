// 回線の状態。getStats() の累計値を、前回との差から読みやすい値にする。

/** getStats() の結果から、表示に使う累計値だけを取り出す。映像がまだなければ null。 */
export function readTotals(reports) {
  const all = [...reports.values()];
  const video = all.find((r) => r.type === 'inbound-rtp' && r.kind === 'video');
  if (!video) return null;
  const transport = all.find((r) => r.type === 'transport');
  const pair = transport && reports.get(transport.selectedCandidatePairId);
  return {
    timestamp: video.timestamp,
    bytes: video.bytesReceived ?? 0,
    frames: video.framesDecoded ?? 0,
    received: video.packetsReceived ?? 0,
    lost: video.packetsLost ?? 0,
    freezes: video.freezeCount ?? 0,
    bufferDelay: video.jitterBufferDelay ?? 0,
    buffered: video.jitterBufferEmittedCount ?? 0,
    roundTrip: pair?.currentRoundTripTime ?? null,
  };
}

/** 2回分の累計値の間の状態。 */
export function compareTotals(before, after) {
  const seconds = (after.timestamp - before.timestamp) / 1000;
  if (seconds <= 0) return null;
  const diff = (key) => Math.max(0, after[key] - before[key]);
  const packets = diff('received') + diff('lost');
  const buffered = diff('buffered');
  return {
    mbps: (diff('bytes') * 8) / seconds / 1_000_000,
    fps: diff('frames') / seconds,
    lossPercent: packets > 0 ? (diff('lost') / packets) * 100 : 0,
    bufferMs: buffered > 0 ? (diff('bufferDelay') / buffered) * 1000 : null,
    roundTripMs: after.roundTrip === null ? null : after.roundTrip * 1000,
    froze: diff('freezes') > 0,
  };
}

export function formatStats({ mbps, fps, lossPercent, bufferMs, roundTripMs, froze }) {
  const parts = [`${mbps.toFixed(1)} Mbps`, `${Math.round(fps)} fps`];
  if (roundTripMs !== null) parts.push(`往復 ${Math.round(roundTripMs)} ms`);
  if (bufferMs !== null) parts.push(`待ち ${Math.round(bufferMs)} ms`);
  parts.push(`損失 ${lossPercent.toFixed(1)}%`);
  if (froze) parts.push('停止あり');
  return parts.join(' ・ ');
}
