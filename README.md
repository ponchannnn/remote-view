# remote-view

自分専用PCの画面とシステム音声を、自分の別端末からリアルタイムに視聴する個人用ツール。

## セットアップ

1. **RPi**：次の1行を実行し、最後に表示される接続コードを控える（[詳細](docs/deploy-signaling.md)）
   ```sh
   curl -fsSL https://github.com/ponchannnn/remote-view/releases/latest/download/setup-rpi.sh | sudo bash
   ```
2. **映す側の PC**（NVIDIA の GPU が必要）：[Releases](https://github.com/ponchannnn/remote-view/releases/latest) の `remote-view-sender-setup.exe` を実行し、接続コードを貼る（[詳細](docs/install-sender.md)）
3. **見る側の PC**：Releases の `remote-view-receiver-setup-<バージョン>.exe` を実行し、接続コードを貼る

署名していないため、Windows の警告（SmartScreen）が出ることがある。「詳細情報」→「実行」で進む。

## 構成

| ディレクトリ | 役割 | 起動 |
|---|---|---|
| `protocol/` | メッセージ型（Rust 共通 crate） | － |
| `signaling/` | シグナリングサーバー（Raspberry Pi 5 / Rust） | `REMOTE_VIEW_TOKEN=<32文字以上> cargo run` |
| `sender/` | 送信側（Windows / Rust） | `sender.example.toml` を `%ProgramData%\remote-view\sender.toml` に置いて編集し、`cargo run`（常駐させるときは下記の手順） |
| `receiver/` | 受信側（Electron / JavaScript） | `npm install && npm start`（インストールして使うときは下記） |

- 設計方針：[CLAUDE.md](CLAUDE.md)
- 作業計画：[docs/sprints.md](docs/sprints.md)
- signaling のデプロイ：[docs/deploy-signaling.md](docs/deploy-signaling.md)
- sender の常駐：[docs/install-sender.md](docs/install-sender.md)
- リリースと自動更新：[docs/release.md](docs/release.md)
- メッセージ仕様：[docs/protocol.md](docs/protocol.md)

## sender のビルド準備（初回のみ）

```powershell
winget install --id LLVM.LLVM --exact   # FFmpeg のバインディング生成に使う libclang
powershell -ExecutionPolicy Bypass -File sender\scripts\setup-ffmpeg.ps1
```

2つ目のコマンドは、バージョンを固定した FFmpeg（NVENC / libopus 有効、LGPL 共有版）を `sender/vendor/ffmpeg` に取得する。必要な DLL はビルド時に実行ファイルの隣へコピーされる。

## receiver のインストーラ

```sh
cd receiver && npm install && npm run build
```

`receiver/dist/remote-view-receiver-setup-<バージョン>.exe` ができる。ビルド済みのものは [Releases](https://github.com/ponchannnn/remote-view/releases/latest) にある。視聴する PC で実行すると、管理者権限なしでインストールされ、スタートメニューとデスクトップに「Remote View」が追加される。

- 接続コードは初回起動時に入力する。インストーラには含まれず、更新やアンインストールでも消えない。`npm start` で入力済みの PC では、そのまま引き継がれる。

## 開発フロー

`main` へは直接 push せず、必ずブランチから PR を出してマージする。

- スプリント本体：`sprint-N/<内容>`。大きいスプリントは検証できる単位で複数の PR に分ける
- スプリント外の作業：`chore/<内容>`、`fix/<内容>`、`docs/<内容>`

PR 前の確認：

```sh
# protocol/、signaling/、sender/ のそれぞれで
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
# receiver/ で
npm test
```
