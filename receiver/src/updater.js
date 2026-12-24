// 自動更新。GitHub Releases の新版を確かめ、ユーザーが選んだときだけ取得して実行する。
import { createHash, createPublicKey, verify } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

const RELEASE_URL = 'https://github.com/ponchannnn/remote-view/releases/latest/download';
// 対になる秘密鍵は GitHub Actions の release 環境にある（docs/release.md）。sender と同じ値。
const PUBLIC_KEY = createPublicKey({
  key: { kty: 'OKP', crv: 'Ed25519', x: '4GYBTTfBgFWEnIEFmS6k5Zp_Rc3nr7NQU7Bu-xPu0ag' },
  format: 'jwk',
});

/** 署名を確かめてから中身を解釈する。 */
export function verifyManifest(manifest, signature) {
  if (!verify(null, manifest, PUBLIC_KEY, signature)) throw new Error('署名が正しくありません');
  return JSON.parse(manifest.toString('utf8'));
}

/** 古い版の署名も有効なので、新しい場合だけ true にする。 */
export function isNewer(version, current) {
  const [a, b] = [version, current].map((text) => {
    if (!/^\d+\.\d+\.\d+$/.test(text)) throw new Error(`版の形式が正しくありません: ${text}`);
    return text.split('.').map(Number);
  });
  const i = a.findIndex((part, index) => part !== b[index]);
  return i >= 0 && a[i] > b[i];
}

export class Updater {
  #fetch;
  #currentVersion;
  #downloadDir;
  #baseUrl;
  #available = null;

  constructor({ fetch, currentVersion, downloadDir, baseUrl = RELEASE_URL }) {
    this.#fetch = fetch;
    this.#currentVersion = currentVersion;
    this.#downloadDir = downloadDir;
    this.#baseUrl = baseUrl;
  }

  /** 新版があればその版、なければ null。 */
  async check() {
    const [manifest, signature] = await Promise.all(
      ['update.json', 'update.json.sig'].map((name) => this.#get(name)),
    );
    const { version, receiver } = verifyManifest(manifest, signature);
    this.#available = isNewer(version, this.#currentVersion) ? receiver : null;
    return this.#available && version;
  }

  /** check() で見つけた新版のインストーラを取得し、検証して、置いた場所を返す。 */
  async download() {
    const { name, sha256 } = this.#available;
    const data = await this.#get(name);
    if (createHash('sha256').update(data).digest('hex') !== sha256) {
      throw new Error('取得したファイルが壊れています');
    }
    await mkdir(this.#downloadDir, { recursive: true });
    const file = path.join(this.#downloadDir, 'remote-view-receiver-setup.exe');
    await writeFile(file, data);
    return file;
  }

  async #get(name) {
    const response = await this.#fetch(`${this.#baseUrl}/${name}`, { cache: 'no-store' });
    if (!response.ok) throw new Error(`${name}: HTTP ${response.status}`);
    return Buffer.from(await response.arrayBuffer());
  }
}
