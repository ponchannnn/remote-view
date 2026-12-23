// 接続設定の保存。token は OS の機能で暗号化し、平文ではディスクに書かない。

import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

export function createConfigStore(file, { encrypt, decrypt }) {
  return {
    // 未設定、または読めない（別のPCからコピーした等）なら null。再入力してもらう。
    async load() {
      try {
        const { signalingUrl, encryptedToken } = JSON.parse(await readFile(file, 'utf8'));
        return { signalingUrl, token: decrypt(encryptedToken) };
      } catch (error) {
        if (error.code !== 'ENOENT') console.warn('設定を読み込めません:', error.message);
        return null;
      }
    },

    async save({ signalingUrl, token }) {
      const data = { signalingUrl, encryptedToken: encrypt(token) };
      await mkdir(path.dirname(file), { recursive: true });
      await writeFile(file, JSON.stringify(data, null, 2));
    },
  };
}
