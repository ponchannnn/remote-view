# remote-view

自分専用PCの画面＋システム音声を、インターネット越しに自分の別端末からリアルタイム閲覧するための個人用ツール。AnyDesk から「操作」機能を取り除き、片方向の視聴に特化したもの。

## 前提・コンテキスト（重要）

- **送信側PCは開発者本人が所有・単独使用するマシン**。ヘッドレス常駐・UI非表示・エラー無通知・自動再起動は、他人を秘密裏に監視するためではなく、**所有者本人がバックグラウンドで邪魔にならずに動かすための運用要件**。第三者を気づかせず監視する用途ではない。
- ネットワーク要件：送信側・受信側ともに家庭用NATの内側にいる想定。**ポート開放はしない**。常時起動している Raspberry Pi 5 をシグナリング兼ランデブーサーバーとして使い、映像本体はP2Pで直接流す。
- 遅延目標：国内P2Pで glass-to-glass 50〜150ms 程度。
- 「送信側は徹底的に軽く、受信側は重くてよい」。重い処理・面倒な処理は受信側（Chromium）に寄せる。

## アーキテクチャ

3コンポーネント構成。映像はP2P、シグナリングと認証のみRPi経由。

```
[送信側 sender (Windows, Rust, 常駐・ヘッドレス)]
   画面キャプチャ → NVENC(H.264)エンコード ─┐
   WASAPI loopback → Opusエンコード ────────┤ WebRTC (media + DataChannel)
                                              │   映像・音声はP2Pで受信側へ直送
   DataChannel受信（設定変更コマンド）←───────┤
        │                                     │
        │ WebSocket (登録/握手/ICE)           │
        ▼                                     │
[RPi signaling (aarch64 Linux, Rust, 常時起動)]  … presence登録 + SDP/ICE中継 + 認証のみ。映像は通さない
        ▲                                     │
        │ WebSocket (握手/ICE)                │
[受信側 receiver (Electron, 重くてOK)]          │
   WebRTC受信 → Chromiumが自動デコード(NVDEC)・描画 ←┘
   設定UI（モニタ/解像度/FPS/ビットレート/コーデック）→ DataChannelで送信側へ
```

### 接続フロー
1. 送信側は起動時にRPiへWebSocketで接続し、`register`（role=sender, token付き）で presence 登録。切断・IP変更時は指数バックオフで再登録。
2. 受信側は見たいときRPiへ接続し、対象senderへの `connect-request` を送る（token認証）。
3. RPiが両者間で Offer/Answer/ICE candidate を中継（握手の瞬間に新鮮なICE情報を交換するので、NATの穴が古くなる問題は起きない）。
4. ICE/STUNでホールパンチング成立 → 以降の映像・音声・制御は全てP2P。RPiは以後ノータッチ。
5. 受信側UIの設定変更は WebRTC DataChannel で送信側へ直送し、送信側がキャプチャ/エンコードを無停止で再構成。

## コンポーネント別スタック

### signaling（RPi / `signaling/`）
- Rust。`tokio` + `axum`（WebSocket）。
- 役割：sender/receiver の presence 管理、token認証、Offer/Answer/ICE のJSON中継のみ。ステートは最小（接続中クライアントの表のみ）。
- RPi 5 は Ubuntu Server (aarch64)。systemd サービスとして常駐。セットアップは `signaling/deploy/setup-rpi.sh` の1行コマンドで、最後に接続コード（URL と token。形式は `docs/protocol.md`）を表示する。
- ターゲット：`aarch64-unknown-linux-gnu`。Pi上で直接 `cargo build --release` するか、開発機からクロスコンパイル。

### sender（Windows / `sender/`）— ここを最軽量に
- Rust。`#![windows_subsystem = "windows"]` でコンソールウィンドウを出さない。ウィンドウもトレイアイコンも持たない完全ヘッドレス。
- 画面キャプチャ：`windows-capture`（Windows.Graphics.Capture ベース）。GPUテクスチャのまま扱い、CPU-GPUコピーを最小化。マルチモニタ対応（キャプチャ対象をモニタ単位で切替）。
- 音声：`wasapi` で2系統を取得し、別々のトラックで送る。
  - Windowsの音声：出力デバイスのループバック録音。
  - マイク：初期値はOFF。受信側で選んだときだけ開き、OFFか視聴終了で必ず閉じる。Windows標準のマイク使用中表示は隠さない。
  - どちらも受信側からデバイス選択・OFFができる。
- 映像エンコード：**NVENC**。`ffmpeg-next`（libav経由で `h264_nvenc`）。CPUはほぼ使わない。
- 音声エンコード：PCM → **Opus**（ffmpeg の `libopus`。同じライブラリで済むので別 crate は使わない）。WebRTCの音声はOpus固定。軽いのでCPUでよい。
- WebRTC：`webrtc`（webrtc-rs 0.21）。エンコード済みデータを実時刻のタイムスタンプでRTP化し、`TrackLocalStaticRTP` に流す（`TrackLocalStaticSample` は固定間隔が前提で、変化時だけ届く画面には合わない）。制御用DataChannelを1本持つ。
- 設定の動的反映：DataChannelで受け取った `set-config` に応じて、モニタ切替・解像度/FPS/ビットレート変更・コーデック切替をストリーム無停止（またはトラック貼り替え）で実施。
- ログ：画面には一切出さず、`tracing` + `tracing-appender` でローテーションするファイルへ。

### receiver（Electron / `receiver/`）— 重くてOK、難所を寄せる
- **JavaScript で書く**（TypeScriptは開発者が深くないため、使うなら最小限に留める）。
- Electron（Chromium）内蔵のWebRTCで受信。デコード（NVDEC）・描画は `<video>` に挿すだけでChromiumが自動処理。自前デコーダは書かない。
- RPiへWebSocket接続し、token入力/ペアリングで対象senderを選択。
- 設定UI：モニタ選択、解像度、FPS、ビットレート、コーデック、Windowsの音声（出力デバイス）、マイクを操作でき、変更を DataChannel 経由で送信側へ送る。送信側から現在の設定状態・利用可能モニタ一覧を受け取って表示。
- 専用アプリとして配布（`electron-builder`）。

## コーデックの制約（必読）
- ブラウザ(Chromium)のWebRTCが受けられるものに限定される。**H.264 を既定**とする（NVENCで安定してGPUエンコードでき、Chromiumが確実にデコードできる唯一のGPU経路）。
- HEVC は Chromium のWebRTC経路では基本的に扱えない。UIの選択肢に安易に出さない。
- 代替候補は VP8 / VP9（ただしNVENCでは出せずソフト寄りになるため「軽さ」とトレードオフ）。UIで切替可能にはするが、既定とフォールバックは常にH.264。
- 音声は Opus 固定。

## 認証・セキュリティ
- 公開エンドポイント（RPi）になるので、RPiのWebSocketサーバーは token 認証必須。未認証クライアントの握手中継は拒否。
- sender/receiver のペアリングは事前共有トークン方式。第三者が勝手に視聴できないこと。
- RPiの公開は **Cloudflare Tunnel**（ポート開放不要、TLSはCloudflareが終端）。signalingは `127.0.0.1` のみで待ち受ける。
- STUN は公開サーバー（`stun:stun.l.google.com:19302`）。対称NAT同士で直結不可の場合に備え、TURNは後続スプリントで任意追加（自前 or 有料）。

## 常駐・耐障害（sender）
- 自動起動：ユーザーのセッションで動くタスク（`sender/scripts/install.ps1`。配布用の exe と zip は `package.ps1` で作る）。1分ごとに起動を試み、動作中なら何もしない。Windowsサービスはデスクトップを取得できないので使わない。
- panic時：ワーカーループを `catch_unwind` で囲み、ログに記録して内部リスタート。上のタスクを外側の安全網とする。
- エラーはユーザーに一切通知しない（ダイアログ・通知・コンソール全て無し）。ファイルログのみ（`%LOCALAPPDATA%\remote-view\logs`）。
- 回線断・グローバルIP変更：RPiへの再登録を指数バックオフでリトライ。

## 設定ファイル（環境固有の値）
リポジトリは public にする予定。**実際のドメイン・token・端末名は、コード・docs・Release の成果物・PR のどれにも書かない**（例示は `rv.example.com`）。インストール後に各端末の設定ファイルへ書き込み、以後それを使う。

| 対象 | 場所 | 主な項目 |
|---|---|---|
| sender | `%ProgramData%\remote-view\sender.toml` | 接続先URL、token、id、表示名 |
| receiver | Electron の `userData` 内 `config.json`（初回起動時に画面で入力） | 接続先URL、token |
| signaling | `/etc/remote-view/signaling.env` | token |

- インストール先とは別の場所に置き、更新やアンインストールで上書き・削除しない。
- token を含むため、読み取りは所有者と管理者に限定する。
- 設定がない・不正なときの既定の接続先は持たない。sender はログに記録して待機し、receiver は入力画面を出す。

## 自動更新
- 配布はこのリポジトリの GitHub Releases（public 化が前提。認証なしで取得できる）。バージョンは git tag（`vX.Y.Z`）に揃える。
- sender：定期的に確認し、**自動で**更新して再起動する。視聴中は適用せず、終わってから行う。通知は出さない。
- receiver：更新があれば「更新」ボタンを表示し、**押されたときだけ**更新する。
- 自動実行されるため、適用前に必ず署名（Ed25519）を検証する。新版がサーバーに登録できなければ旧版へ戻す。
- sender の入れ替えは `remote-view-launcher.exe` が行う。ファイアウォールの許可はパスごとなので、sender の場所は変えない。
- 手順と鍵の扱いは `docs/release.md`。手元で作った exe と zip は token を含むことがあるため、Release に載せない。

## リポジトリ構成
```
/
  CLAUDE.md              このファイル
  docs/
    sprints.md           スプリント分割（作業はこの順で進める）
    protocol.md          シグナリング/制御メッセージのスキーマ（Sprint 0で作成）
    protocol-examples.json  両実装のテストが読む共有サンプル
    deploy-signaling.md  RPi へのデプロイ手順（systemd / Cloudflare Tunnel）
    install-sender.md    送信側 PC への常駐手順
    release.md           リリース手順、自動更新の仕組み、署名鍵の扱い
    update-example/      両実装のテストが読む、署名済みの更新情報の見本
  protocol/              Rust 共通crate（メッセージ型。signaling と sender が使う）
  signaling/             Rust (aarch64 Linux / RPi)
  sender/                Rust (Windows x86_64)
  receiver/              Electron (JavaScript)
```

## プロトコル方針
- シグナリング（WebSocket/JSON）と 制御（DataChannel/JSON）のメッセージ型を `docs/protocol.md` に一元定義。
- Rust側は `protocol/` crate（serde構造体、senderとsignalingで共有）、receiverはJS(プレーンオブジェクト)で**同じスキーマを手動ミラー**する（JSとRustでcrate共有はしない）。スキーマ変更時は両側とprotocol.mdを必ず揃える。

## ビルド/実行
- signaling：`cd signaling && cargo run`（Pi上）。本番は systemd unit。
- sender：`cd sender && cargo build --release`。初回は LLVM（libclang）と `sender/scripts/setup-ffmpeg.ps1` が必要（README 参照）。FFmpeg は BtbN の LGPL 共有版をバージョンと SHA-256 で固定している。
- receiver：`cd receiver && npm install && npm start`。配布は `npm run build`（electron-builder）。

## 規約
- Rust 2021、`cargo fmt` / `cargo clippy` を通す。
- コミットは各スプリントの区切りで動く状態を保つ。
- 秘密情報（token等）はコミットしない。`.env` / 設定ファイルは `.gitignore`。
- 各スプリントは「単体で起動・検証できる成果物」で終える（詳細は docs/sprints.md）。
