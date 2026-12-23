import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { createConfigStore } from '../src/config-store.js';

const crypto = {
  encrypt: (text) => Buffer.from(text).toString('hex'),
  decrypt: (data) => Buffer.from(data, 'hex').toString(),
};

test('設定を保存して読み戻せる。token は平文で残らない', async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), 'remote-view-'));
  t.after(() => rm(dir, { recursive: true }));
  const file = path.join(dir, 'sub', 'config.json');
  const store = createConfigStore(file, crypto);
  assert.equal(await store.load(), null);

  const config = { signalingUrl: 'wss://rv.example.com/ws', token: 'secret-token' };
  await store.save(config);
  assert.deepEqual(await store.load(), config);
  assert.ok(!(await readFile(file, 'utf8')).includes('secret-token'));

  await writeFile(file, 'broken');
  assert.equal(await store.load(), null);
});
