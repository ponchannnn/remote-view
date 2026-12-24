# スプリント計画

各スプリントは「単体で起動・検証できる状態」で終える。Claude Code のセッションはスプリント単位で区切ると効率がよい。リスクの高い統合（webrtc-rs ↔ ブラウザの疎通）を、重いメディア処理に手を付ける前（Sprint 2）に潰す順序にしてある。

---

## Sprint 0 — 足場づくり & プロトコル定義
**目的：** 3プロジェクトの雛形が立ち上がり、全員が同じメッセージ仕様を共有している状態。

- [x] リポジトリ構成を作成（`signaling/` `sender/` `receiver/`、`docs/`）
- [x] `signaling/` `sender/` が `cargo run` でhello-world起動、`receiver/` が `npm start` で空ウィンドウ起動
- [x] `docs/protocol.md` を作成：
  - シグナリング（WebSocket/JSON）：`register` / `connect-request` / `offer` / `answer` / `ice-candidate` / `error` の型とフィールド
  - 制御（DataChannel/JSON）：`set-config`（monitor, width, height, fps, bitrate, codec）/ `config-state` / `monitor-list` の型
  - token認証の受け渡し方
- [x] senderのRust側に serde 構造体、receiverのJS側に対応オブジェクトを置き、スキーマを手動ミラー

**完了条件：** 3つとも起動する。protocol.md に全メッセージ型が揃っている。

---

## Sprint 1 — シグナリングサーバー（RPi）
**目的：** RPiが presence 管理と握手中継をできる。

- [x] `tokio` + `axum` でWebSocketサーバー
- [x] token認証（未認証は接続拒否）
- [x] presence レジストリ（接続中の sender を id で管理、切断で除去）
- [x] receiver からの `connect-request` を対象 sender へルーティング
- [x] `offer` / `answer` / `ice-candidate` を双方向に中継
- [x] systemd unit ファイル（Pi常駐用）とクロスコンパイル手順（`aarch64-unknown-linux-gnu`）をdocsに

**完了条件：** 2つのダミーWSクライアント（wscat等）で登録→接続要求→メッセージ往復が中継される。

---

## Sprint 2 — WebRTC疎通（ダミー映像）※最重要の山
**目的：** 実キャプチャ抜きで、sender(Rust/webrtc-rs) → receiver(Electron) の映像疎通とDataChannelを成立させる。ここで統合の難所を全部出し切る。

- [x] sender：`webrtc` crate で PeerConnection、STUN設定、テストパターン（または固定H.264サンプル）を `TrackLocalStaticSample` で送出
- [x] 接続先URLとtokenを設定ファイルから読む（sender は `sender.toml`、receiver は初回入力を `config.json` に保存。場所は CLAUDE.md 参照）
- [x] sender ⇄ RPi のシグナリング実装（Sprint1のサーバーと接続、Offer生成）
- [x] receiver：RPiへ接続、token入力、senderを選んで握手、受信映像を `<video>` に表示
- [x] DataChannel を1本張り、receiver→sender で疎通確認（echoでよい）
- [x] ICE/ホールパンチングが実NAT越しで成立することを確認

**完了条件：** 別回線の受信側で、送信側のテスト映像が表示され、DataChannelのメッセージが届く。

---

## Sprint 3 — 実キャプチャ & エンコード（sender）
**目的：** ダミートラックを本物の画面＋音声に置き換える。

- [x] `windows-capture` で全画面キャプチャ（まずはプライマリモニタ固定）
- [x] `ffmpeg-next` + `h264_nvenc` でH.264エンコード → 既存のmediaトラックへ流す
- [x] NVENC対応ffmpegのリンク環境を確立（**ここが環境構築の最大の山、最初に潰す**）
- [x] `wasapi` ループバックでシステム音取得 → Opusエンコード → 音声トラックで送出
- [x] `wasapi` でマイク取得 → 別の音声トラックで送出（視聴開始で自動ON、視聴終了で閉じる。まずは既定デバイス固定）
- [x] 送信側CPU負荷が低いことを確認（エンコードがGPUに乗っているか）

**完了条件：** 受信側で送信側のリアル画面と音声がリアルタイムに見え/聞こえる。

---

## Sprint 4 — 制御チャネル & 動的再構成
**目的：** 受信側UIから設定を変え、送信側が無停止で反映する。

- [x] receiver に設定UI：モニタ選択 / 解像度 / FPS / ビットレート / コーデック
- [x] sender が利用可能モニタ一覧を `monitor-list` で通知、現在値を `config-state` で通知
- [x] `set-config` 受信で：解像度・FPS・ビットレート変更、モニタ切替、コーデック切替（H.264既定 / VP8 / VP9）をストリーム無停止 or トラック貼り替えで反映
- [x] 音声の選択UI：Windowsの音声（出力デバイス）とマイク（入力デバイス）をそれぞれ選択・OFF・音量調整。`audio-device-list` で一覧を通知し、デバイスの抜き差しにも追従
- [x] コーデックはブラウザWebRTCが受けられるものだけを提示（HEVCは出さない）

**完了条件：** 視聴中にUI操作で解像度・モニタ・ビットレート等が切り替わる。

---

## Sprint 5 — ヘッドレス化 & 耐障害（sender）
**目的：** 気づかれず静かに常駐し、勝手に復帰する。

- [x] `#![windows_subsystem = "windows"]` でコンソール非表示、ウィンドウ・トレイ無し
- [x] `tracing` + ローテーションファイルログ（画面出力は完全ゼロ）
- [x] ワーカーループを `catch_unwind` で保護し、panic時はログ記録→内部再起動
- [x] ログオン中に動くタスク（異常終了時は1分以内に再起動）。サービスは画面を取得できないため不採用。インストール手順をdocsに
- [x] 回線断・グローバルIP変更時のRPi再登録（指数バックオフ）
- [x] エラーをユーザーに一切通知しないことを再確認（ダイアログ/通知/コンソール無し）

**完了条件：** 送信側PCを再起動すると自動で常駐復帰し、回線を切って戻すと自動再接続する。画面には何も出ない。

---

## Sprint 6 — 仕上げ & セキュリティ
**目的：** 実用に耐える堅牢さと配布。

- [ ] TURNフォールバック（対称NAT同士で直結不可時の中継）を任意で追加（別回線から直結できているため保留）
- [x] 第三者視聴不可の再確認（ペアリングのUX改善は、Sprint 8 の接続コードで行う）
- [x] ビットレート自動調整（輻輳時の画質低下）と、失われたパケットの再送
- [x] 通信状態の表示（ビットレート・fps・遅延・損失）
- [ ] マルチモニタの複数同時送出（必要なら）
- [x] sender のインストーラ、receiver の `electron-builder` 配布ビルド
- [x] RPi signaling の堅牢化（再接続時の掃除、ログ）

**完了条件：** 新しい環境にインストールして、トークンだけで繋がる。

---

## Sprint 7 — 自動更新
**目的：** GitHub Releases に新しい版を出せば、両端末が更新される。Sprint 6 のインストーラが前提。

- [x] tag の push で sender / receiver をビルドし、署名付きで Release に載せる GitHub Actions
- [x] リポジトリを public にする（事前に履歴・PR・Release に実メール、ドメイン、token がないことを確認）
- [x] 更新しても設定ファイルが維持されることを確認
- [x] sender：定期確認 → ダウンロード → 署名検証 → 視聴していないときに自動適用・再起動。起動に失敗したら旧版へ戻す
- [x] receiver：更新があれば「更新」ボタンを表示し、押されたら更新して再起動
- [x] プロトコル非互換の更新で片側だけ新しくなった場合の挙動を決める（`protocolVersion`）

**完了条件：** 新しい Release を出すと sender は無操作で更新され、receiver にはボタンが出て、押すと更新される。

---

## Sprint 8 — ワンクリックセットアップ
**目的：** ファイルのコピー、設定ファイルの編集、サービスの登録を手作業でしない。Sprint 7 の署名付き Release が前提。

各端末で1つ実行するだけで、初期設定をすべて終える。入力するのは、RPi ではホスト名、PC では接続コードだけ。

- [ ] 接続コード：接続先 URL と token を1つにまとめた文字列。RPi のセットアップが最後に表示し、sender と receiver に貼り付ける（token と同じ秘密情報として扱う）
- [ ] RPi：1行のコマンドで、バイナリの取得と検証、空きポートの選択、token の生成、systemd 登録、起動確認まで行う
- [ ] RPi：Cloudflare Tunnel の設定。cloudflared が未導入なら導入から行い、使用中なら既存の設定をバックアップして1件だけ足す。管理画面で運用している場合は、入力する値を表示する
- [ ] sender：セットアップ exe をダブルクリックし、接続コードを貼ると、VC++ ランタイムの確認、配置、`sender.toml` の作成と読み取り制限、常駐登録、接続確認まで行う
  - [x] 先行分：設定入りの zip を展開して `setup.cmd` を実行すると、配置、読み取り制限、ファイアウォールの確認、常駐登録、接続確認まで済む（接続コードと exe 化は未着手）
- [ ] receiver：インストーラの後、初回画面に接続コードを貼るだけで接続できる
- [ ] 何度実行しても安全にする。既存の token と設定は保持し、途中で失敗したらどこで止まったかと直し方を表示する
- [ ] アンインストールも1つの操作で行い、他のサービスや Tunnel の設定には触れない

**完了条件：** 何も入っていない RPi と PC 2台で、ファイルのコピーも編集もせずに視聴まで到達する。

---

## 進め方メモ
- Sprint 2 を越えれば一番の不確実性は消える。ここに時間をかけてよい。
- Sprint 3 の NVENC対応ffmpegリンクは別で詰まりやすいので、Sprint 2 と並行で環境だけ先に用意しておくと手戻りが少ない。
- 各スプリント末でコミットし、動く状態を常に残す。
