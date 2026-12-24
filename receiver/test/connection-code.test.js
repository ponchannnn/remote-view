import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

import { parseConnectionCode } from '../src/renderer/connection-code.js';

// RPi のセットアップが作るコードも、同じ見本と照合している。
const { code, ...expected } = JSON.parse(
  await readFile(new URL('../../docs/connection-code-example.json', import.meta.url)),
);

test('a code gives the URL and token, even when wrapped over lines', async () => {
  assert.deepEqual(await parseConnectionCode(code), expected);
  assert.deepEqual(await parseConnectionCode(` ${code.slice(0, 40)}\r\n${code.slice(40)}\n`), expected);
});

test('damaged codes are rejected without repeating the content', async () => {
  const damaged = ['', 'rv1', 'rv2' + code.slice(3), code.slice(0, -1), code.slice(0, 30), code.replace('d3', 'd4')];
  for (const text of damaged) {
    await assert.rejects(parseConnectionCode(text), (e) => !e.message.includes(expected.token));
  }
});
