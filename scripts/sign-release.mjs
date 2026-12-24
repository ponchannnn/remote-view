// 配布ファイルの一覧（update.json）を作り、署名する。GitHub Actions の release が使う。
//
//   node scripts/sign-release.mjs <版> <フォルダ>
//
// フォルダに配布ファイルを置いておく。秘密鍵（PEM）は環境変数 UPDATE_SIGNING_KEY で渡す。
import { createHash, sign } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const [version, dir] = process.argv.slice(2);
if (!/^\d+\.\d+\.\d+$/.test(version ?? '') || !dir) {
  throw new Error('usage: sign-release.mjs <X.Y.Z> <dir>');
}

function describe(name) {
  const data = readFileSync(path.join(dir, name));
  return { name, size: data.length, sha256: createHash('sha256').update(data).digest('hex') };
}

const manifest = Buffer.from(
  JSON.stringify(
    {
      version,
      sender: describe('remote-view-sender.zip'),
      receiver: describe(`remote-view-receiver-setup-${version}.exe`),
      signaling: describe('remote-view-signaling-aarch64.tar.gz'),
    },
    null,
    2,
  ),
);
writeFileSync(path.join(dir, 'update.json'), manifest);
writeFileSync(
  path.join(dir, 'update.json.sig'),
  sign(null, manifest, process.env.UPDATE_SIGNING_KEY),
);
