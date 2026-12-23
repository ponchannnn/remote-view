# sender の常駐

送信側 PC にインストールし、ログオン中は常に動かしておく手順。管理者権限は不要。

## インストール

[README](../README.md) のビルド準備を済ませてから、リポジトリのルートで実行する。

```powershell
cd sender
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

次に、設定ファイルを置いて編集する。

```powershell
New-Item -ItemType Directory -Force "$env:ProgramData\remote-view"
Copy-Item sender.example.toml "$env:ProgramData\remote-view\sender.toml"
notepad "$env:ProgramData\remote-view\sender.toml"
```

設定は接続のたびに読み直すので、保存すれば1分以内に反映される。接続済みの間に変えた内容は、次に接続し直したときに反映される。

更新するときは、ビルドして `install.ps1` をもう一度実行する。設定ファイルはそのまま残る。

## 動作の確認

画面には何も出ない。ログで確認する。`登録しました` と出ていれば接続できている。

```powershell
Get-Content "$env:LOCALAPPDATA\remote-view\logs\*.log" -Encoding UTF8 -Tail 20
```

ログは日ごとに分かれ、14日分を残す。時刻は UTC（日本時間より9時間遅い）。

## 仕組み

| 起きること | 動作 |
|---|---|
| PC の再起動 | **ログオンしてから**1分以内に起動する |
| プロセスの異常終了 | タスクスケジューラが1分以内に起動し直す |
| 内部の panic | ログに残し、5秒後に内部で作り直す |
| 回線断、IP アドレスの変更 | 最長75秒で気づき、1〜60秒の間隔で再接続を繰り返す |

タスク `remote-view-sender` が1分ごとに起動を試み、動作中なら何もしない。Windows サービスはデスクトップの画面を取得できないため使わない。

## 制約

- **ログオンするまで視聴できない。** 停電や Windows Update による再起動の後も同じ。
- **PC がスリープしている間は接続できない。** 電源設定でスリープを無効にしておく。視聴中だけは、sender がスリープと画面の消灯を防ぐ。
- ロック画面や UAC の確認画面は、Windows の制限で映らないことがある。

## アンインストール

```powershell
powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1
```

設定ファイル（`%ProgramData%\remote-view`）とログ（`%LOCALAPPDATA%\remote-view`）は残る。不要なら手で消す。
