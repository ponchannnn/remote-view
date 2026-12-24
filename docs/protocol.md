# プロトコル仕様（version 1）

シグナリング（WebSocket）と制御（DataChannel）のメッセージ定義。**このファイルが正**で、実装は手動ミラーする。

| 実装 | 場所 |
|---|---|
| sender・signaling (Rust / serde) | `protocol/src/lib.rs`（共通 crate） |
| receiver (JS) | `receiver/src/protocol.js` |
| 共有サンプル | `docs/protocol-examples.json` |

スキーマを変えるときは上の3つと本書を必ず同時に更新する。`protocol-examples.json` は Rust と JS 双方のテストが読み込み、全メッセージ型が解釈できることを検証する（片側だけの変更はテストで落ちる）。

## 共通ルール

- 1メッセージ = 1つのJSONオブジェクト（テキストフレーム / テキストメッセージ）。
- `type` で種別を判定する。値は kebab-case、フィールド名は camelCase。
- 表の「任意」のフィールドは、値がなければ**省略する**（`null` は送らない）。
- 未知のフィールドは無視する。未知の `type` はログに残して無視する（signaling サーバーは `error` / `bad-message` を返す）。

## 互換性

自動更新では、sender・receiver・signaling が同時に新しくなるとは限らない。

- フィールドや `type` の追加など、古い側が無視しても困らない変更では `protocolVersion` を上げない。新しい側は、相手が対応していない場合も動くようにする。
- 互換性のない変更では `protocolVersion` を上げる。**先に、新旧両方を受け入れる signaling をデプロイしてから**、sender と receiver を出す。
- 順序を誤ってサーバーに `unsupported-version` で拒否されると、sender は登録できないので旧版に自動で戻る。receiver は、更新が必要なことを表示する。

## 接続コード

接続先 URL と token を1つにまとめた文字列。RPi のセットアップが作り、sender と receiver のセットアップで貼り付ける。**token と同じ秘密情報**として扱う。

```
rv1.<base64url("<URL>\n<token>")>.<SHA-256 の先頭8桁>
```

- base64url は末尾の `=` を付けない。SHA-256 は、エンコード前の内容から計算した16進数。コピー漏れを見つけるためのもので、改ざんは防がない。
- 読む側は、空白と改行を無視する。
- 見本：[connection-code-example.json](connection-code-example.json)

## 1. シグナリング（WebSocket）

エンドポイント：`/ws`。1メッセージは最大 256 KiB。インターネット越しでは token と SDP が平文で流れないよう `wss://` を使う（TLS は Cloudflare Tunnel が終端する）。

### 1.1 認証

1. 接続後、クライアントは**最初のメッセージとして** `register` を送り、事前共有 token を渡す。sender も receiver も同じ。
2. 成功すればサーバーは `registered` を返す。
3. token 不一致なら `error`（`unauthorized`）を返して切断する。5秒以内に `register` が来ない場合も切断する。
4. `registered` になるまで、他のメッセージは一切処理も中継もしない（不正なメッセージも含め、エラーを返して切断する）。

token は URL のクエリに載せない（アクセスログやプロキシに残るため）。ブラウザの WebSocket API は任意のヘッダを付けられないので、最初のメッセージで渡す方式に統一する。token はログに出力しない。

**生存確認**：サーバーは30秒ごとに WebSocket の Ping を送り、75秒間何も受信しなければ切断する。sender も75秒間何も受信しなければ切断とみなして再接続する（無通信の接続が経路上で切られるのを防ぎ、回線断にも気づけるようにする）。

### 1.2 接続シーケンス

```
sender                    signaling                    receiver
  | -- register ------------> |                            |
  | <------------ registered -|                            |
  |                           | <------------- register -- |
  |                           | - registered ------------> |
  |                           | - sender-list -----------> |
  |                           | <------ connect-request -- |  senderId
  | <-------- connect-request |                            |  senderId + sessionId（サーバーが採番）
  | -- offer ---------------> | - offer -----------------> |
  | <----------------- answer | <---------------- answer - |
  | <-- ice-candidate ------> | <-------- ice-candidate -> |  双方向
  | <============ 映像・音声・DataChannel は P2P =========> |
```

- Offer は**常に sender が作る**（メディアと DataChannel を持つ側）。
- `sessionId` はサーバーが採番する。receiver は受け取った `offer` で初めて知る。
- サーバーは、そのセッションの当事者から来たメッセージだけを相手へ中継する。

### 1.3 メッセージ

#### `register`（client → server）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `protocolVersion` | integer | ✓ | 現在は `1` |
| `role` | `"sender"` \| `"receiver"` | ✓ | |
| `id` | string | ✓ | クライアントID。sender は再起動しても同じ値を使う |
| `name` | string | 任意 | UI 表示名 |
| `token` | string | ✓ | 事前共有 token |

同じ `id` の sender が既に登録済みなら、**新しい接続を優先**し古い接続を切る（回線断のあと、サーバーに残った古い接続のせいで再登録できなくなるのを防ぐ）。

#### `registered`（server → client）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `id` | string | ✓ | 登録された ID |

#### `sender-list`（server → receiver）
receiver の登録直後と、sender の増減時に送る。
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `senders` | `{ id: string, name?: string }[]` | ✓ | 接続中の sender |

#### `connect-request`（receiver → server → sender）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `senderId` | string | ✓ | 視聴対象 |
| `sessionId` | string | 任意 | receiver は送らない。サーバーが中継時に必ず付ける |

#### `offer`（sender → receiver）/ `answer`（receiver → sender）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `sessionId` | string | ✓ | |
| `sdp` | string | ✓ | SDP 本文 |

#### `ice-candidate`（双方向）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `sessionId` | string | ✓ | |
| `candidate` | object | ✓ | `RTCIceCandidateInit` 相当。下表 |

| `candidate` 内 | 型 | 必須 |
|---|---|---|
| `candidate` | string | ✓ |
| `sdpMid` | string | 任意 |
| `sdpMLineIndex` | integer | 任意 |
| `usernameFragment` | string | 任意 |

ブラウザの `RTCIceCandidate.toJSON()` は値がないと `null` を返すので、receiver は `null` のフィールドを除いてから送る。

#### `session-closed`（双方向 / server → client）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `sessionId` | string | ✓ | |
| `reason` | string | 任意 | ログ用 |

P2P の確立前に当事者が中止したときに送るほか、片方の WebSocket が切れたときにサーバーが相手へ送る。**P2P の確立後に届いたものは無視する**（シグナリングが落ちても視聴は続く）。確立後の終了は、PeerConnection を閉じることで伝える。相手は制御用 DataChannel のクローズか接続状態の変化で気づく。

#### `error`（server → client）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `code` | string | ✓ | 下表 |
| `message` | string | ✓ | ログ向けの説明 |
| `sessionId` | string | 任意 | 特定セッションのエラーの場合 |

| `code` | 意味 | 切断 |
|---|---|---|
| `unauthorized` | token 不一致、または未登録のまま他のメッセージを送った | する |
| `unsupported-version` | `protocolVersion` が非対応 | する |
| `bad-message` | JSON やスキーマが不正、またはその role では送れないメッセージ | しない（登録前はする） |
| `sender-not-found` | 対象 sender が未接続 | しない |
| `session-not-found` | 存在しない、または当事者でない `sessionId` | しない |

## 2. 制御（DataChannel）

sender が Offer を作る前に、label `control`・ordered・reliable で1本作る。

チャネルが開いたら sender は `monitor-list`、`audio-device-list`、`config-state` の順に送る。以後は変化のたびに送る。

#### `set-config`（receiver → sender）
**変更したい項目だけ**を送る部分更新。省略した項目は現状維持。
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `requestId` | string | ✓ | 応答との対応付け |
| `monitor` | string | 任意 | `monitor-list` の `id` |
| `width` / `height` | integer | 任意 | 送出解像度(px)。偶数。必ず両方まとめて指定 |
| `fps` | integer | 任意 | |
| `bitrate` | integer | 任意 | 映像のビットレートの上限(**bps**)。回線が混むと sender が自動で下げる |
| `codec` | `"h264"` \| `"vp8"` \| `"vp9"` | 任意 | 既定は `h264` |
| `systemAudio` | 音声ソース | 任意 | 送る Windows の音声（出力デバイスのループバック） |
| `mic` | 音声ソース | 任意 | 送るマイク（入力デバイス） |

**音声ソース**は次のいずれかの文字列。
- `"off"`：送らない（デバイスも開かない）
- `"default"`：Windows の既定デバイス。既定が変われば追従する
- `audio-device-list` の `id`：そのデバイスに固定

#### `config-state`（sender → receiver）
現在**実際に適用されている**設定の全量。`set-config` には成否を問わず必ずこれを1回返す。
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `requestId` | string | 任意 | `set-config` への応答なら同じ値 |
| `monitor` | string | ✓ | |
| `width` / `height` | integer | ✓ | |
| `fps` | integer | ✓ | |
| `bitrate` | integer | ✓ | bps |
| `codec` | 同上 | ✓ | |
| `systemAudio` / `mic` | 音声ソース | ✓ | 視聴開始時は `systemAudio` が `"default"`、`mic` が `"off"`。該当デバイスがなければ、つながるまで無音 |
| `error` | string | 任意 | 適用に失敗した理由。このとき他の項目は変更前の値 |

#### `monitor-list`（sender → receiver）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `monitors` | 下表の配列 | ✓ | |

| `monitors[]` 内 | 型 | 必須 |
|---|---|---|
| `id` | string | ✓ |
| `name` | string | ✓ |
| `width` / `height` | integer | ✓ |
| `primary` | boolean | ✓ |

#### `audio-device-list`（sender → receiver）
| フィールド | 型 | 必須 | 説明 |
|---|---|---|---|
| `outputs` | 下表の配列 | ✓ | `systemAudio` の選択肢 |
| `inputs` | 下表の配列 | ✓ | `mic` の選択肢 |

| 配列要素 | 型 | 必須 | 説明 |
|---|---|---|---|
| `id` | string | ✓ | WASAPI のデバイスID |
| `name` | string | ✓ | |
| `default` | boolean | ✓ | 現在の既定デバイスか |

## 3. メディアトラック

Windows の音声とマイクはミックスせず、**別々の Opus トラック**で送る（receiver で個別に音量調整・ミュートできるようにするため）。receiver は MediaStream の ID で見分ける。

| MediaStream ID | トラック |
|---|---|
| `screen` | 映像 + Windows の音声 |
| `mic` | マイク |

音声ソースが `"off"` でもトラック自体は残し、サンプルの送出だけを止める（切替時の再ネゴシエーションを避ける）。

マイクは receiver で選ばれたときだけ開き、`"off"` にするか視聴が終われば必ず閉じる。
