# remote-view

自分専用PCの画面とシステム音声を、自分の別端末からリアルタイムに視聴する個人用ツール。

| ディレクトリ | 役割 | 起動 |
|---|---|---|
| `protocol/` | メッセージ型（Rust 共通 crate） | － |
| `signaling/` | シグナリングサーバー（Raspberry Pi 5 / Rust） | `REMOTE_VIEW_TOKEN=<32文字以上> cargo run` |
| `sender/` | 送信側（Windows / Rust） | `sender.example.toml` を `%ProgramData%\remote-view\sender.toml` に置いて編集し、`cargo run`（常駐させるときは下記の手順） |
| `receiver/` | 受信側（Electron / JavaScript） | `npm install && npm start` |

- 設計方針：[CLAUDE.md](CLAUDE.md)
- 作業計画：[docs/sprints.md](docs/sprints.md)
- signaling のデプロイ：[docs/deploy-signaling.md](docs/deploy-signaling.md)
- sender の常駐：[docs/install-sender.md](docs/install-sender.md)
- メッセージ仕様：[docs/protocol.md](docs/protocol.md)

## sender のビルド準備（初回のみ）

```powershell
winget install --id LLVM.LLVM --exact   # FFmpeg のバインディング生成に使う libclang
powershell -ExecutionPolicy Bypass -File sender\scripts\setup-ffmpeg.ps1
```

2つ目のコマンドは、バージョンを固定した FFmpeg（NVENC / libopus 有効、LGPL 共有版）を `sender/vendor/ffmpeg` に取得する。必要な DLL はビルド時に実行ファイルの隣へコピーされる。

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
