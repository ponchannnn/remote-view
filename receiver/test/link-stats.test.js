import assert from 'node:assert/strict';
import { test } from 'node:test';

import { compareTotals, formatStats, readTotals } from '../src/renderer/link-stats.js';

const report = (values) =>
  new Map([
    ['V', { type: 'inbound-rtp', kind: 'video', ...values }],
    ['A', { type: 'inbound-rtp', kind: 'audio', bytesReceived: 999 }],
    ['T', { type: 'transport', selectedCandidatePairId: 'P' }],
    ['P', { type: 'candidate-pair', currentRoundTripTime: 0.012 }],
  ]);

test('rates are computed from the difference between two readings', () => {
  const before = readTotals(
    report({ timestamp: 1000, bytesReceived: 0, framesDecoded: 10, packetsReceived: 100 }),
  );
  const after = readTotals(
    report({
      timestamp: 3000, bytesReceived: 2_000_000, framesDecoded: 130, packetsReceived: 1090,
      packetsLost: 10, freezeCount: 1, jitterBufferDelay: 1.2, jitterBufferEmittedCount: 120,
    }),
  );
  const stats = compareTotals(before, after);
  assert.equal(stats.mbps, 8);
  assert.equal(stats.fps, 60);
  assert.equal(stats.lossPercent, 1);
  assert.equal(
    formatStats(stats),
    '8.0 Mbps ・ 60 fps ・ 往復 12 ms ・ 待ち 10 ms ・ 損失 1.0% ・ 停止あり',
  );
});

test('missing data is left out instead of shown as zero', () => {
  assert.equal(readTotals(new Map()), null);
  const totals = readTotals(new Map([['V', { type: 'inbound-rtp', kind: 'video', timestamp: 1 }]]));
  assert.equal(compareTotals(totals, totals), null);
  const stats = compareTotals(totals, { ...totals, timestamp: 1001 });
  assert.equal(formatStats(stats), '0.0 Mbps ・ 0 fps ・ 損失 0.0%');
});
