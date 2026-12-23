// 共有サンプルを使い、スキーマが docs/protocol.md と一致することを確認する。
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  CONTROL_MESSAGES,
  SIGNALING_MESSAGES,
  parseControlMessage,
  parseSignalingMessage,
} from '../src/protocol.js';

const examples = JSON.parse(
  readFileSync(new URL('../../docs/protocol-examples.json', import.meta.url), 'utf8'),
);

for (const [section, schemas, parse] of [
  ['signaling', SIGNALING_MESSAGES, parseSignalingMessage],
  ['control', CONTROL_MESSAGES, parseControlMessage],
]) {
  test(`${section}: 全サンプルを解釈できる`, () => {
    for (const example of examples[section]) {
      assert.deepEqual(parse(JSON.stringify(example)), example);
    }
  });

  test(`${section}: サンプルとスキーマの型・フィールドが過不足なく一致する`, () => {
    const seen = {};
    for (const { type, ...fields } of examples[section]) {
      seen[type] = new Set([...(seen[type] ?? []), ...Object.keys(fields)]);
    }
    const actual = Object.fromEntries(
      Object.entries(schemas).map(([type, fields]) => [type, new Set(Object.keys(fields))]),
    );
    assert.deepEqual(actual, seen);
  });
}

test('不正なメッセージを拒否する', () => {
  assert.throws(() => parseSignalingMessage('not json'));
  assert.throws(() => parseSignalingMessage('null'), /unknown message type/);
  assert.throws(() => parseSignalingMessage('{"type":"toString"}'), /unknown message type/);
  assert.throws(() => parseSignalingMessage('{"type":"offer","sessionId":"s"}'), /offer\.sdp/);
  assert.throws(
    () => parseControlMessage('{"type":"set-config","requestId":"r","codec":"hevc"}'),
    /set-config\.codec/,
  );
});
