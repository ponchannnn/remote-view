import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { isNewer, Updater, verifyManifest } from '../src/updater.js';

// sender のテストも同じファイルを読み、鍵と形式が揃っていることを確かめる。
const example = (name) => readFile(new URL(`../../docs/update-example/${name}`, import.meta.url));
const manifest = await example('update.json');
const signature = await example('update.json.sig');

/** 見本の署名済み一覧と、`installer` の中身を返すサーバーの代わり。 */
const fetchWith = (installer) => async (url) => {
  const files = { 'update.json': manifest, 'update.json.sig': signature };
  return new Response(files[url.split('/').at(-1)] ?? installer);
};

test('only signed manifests are accepted', () => {
  assert.equal(verifyManifest(manifest, signature).version, '0.0.1');
  const changed = Buffer.from(manifest);
  changed[20] ^= 1;
  assert.throws(() => verifyManifest(changed, signature));
  assert.throws(() => verifyManifest(manifest, signature.subarray(1)));
});

test('versions are compared as numbers', () => {
  assert.equal(isNewer('0.10.0', '0.9.9'), true);
  assert.equal(isNewer('1.0.0', '1.0.0'), false);
  assert.equal(isNewer('0.9.9', '1.0.0'), false);
  assert.throws(() => isNewer('1.0.0-beta', '1.0.0'));
});

test('an installer is saved only when it matches the signed manifest', async (t) => {
  const downloadDir = await mkdtemp(path.join(os.tmpdir(), 'rv-updater-'));
  t.after(() => rm(downloadDir, { recursive: true }));
  const updater = (installer, currentVersion = '0.0.0') =>
    new Updater({ fetch: fetchWith(installer), currentVersion, downloadDir });

  assert.equal(await updater('b\n', '0.0.1').check(), null);

  const tampered = updater('tampered');
  assert.equal(await tampered.check(), '0.0.1');
  await assert.rejects(tampered.download());

  const good = updater('b\n');
  await good.check();
  assert.equal(await readFile(await good.download(), 'utf8'), 'b\n');
});
