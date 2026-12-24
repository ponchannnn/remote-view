// 接続コード：接続先 URL と token を1つにまとめた文字列（docs/protocol.md 参照）。

const hex = (bytes) => [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** 途中が欠けているなど、正しくないコードでは例外を投げる。 */
export async function parseConnectionCode(text) {
  // 端末からのコピーでは、折り返しの位置に改行や空白が入ることがある。
  const [prefix, body, checksum, ...rest] = text.replace(/\s/g, '').split('.');
  if (prefix !== 'rv1' || !checksum || rest.length > 0 || !/^[\w-]+$/.test(body)) {
    throw new Error('接続コードの形式が正しくありません');
  }
  let payload;
  try {
    const binary = atob(body.replaceAll('-', '+').replaceAll('_', '/'));
    payload = Uint8Array.from(binary, (char) => char.charCodeAt(0));
  } catch {
    throw new Error('接続コードの形式が正しくありません');
  }
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', payload));
  if (hex(digest.subarray(0, 4)) !== checksum) {
    throw new Error('接続コードが途中で欠けているか、変わっています。もう一度コピーしてください');
  }
  const [signalingUrl, token] = new TextDecoder().decode(payload).split('\n');
  if (!/^wss?:\/\/./.test(signalingUrl) || !token) {
    throw new Error('接続コードの内容が正しくありません');
  }
  return { signalingUrl, token };
}
