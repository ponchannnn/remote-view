# sender の常駐

送信側 PC にインストールし、ログオン中は常に動かしておく手順。管理者権限は不要。

## インストール

1. [Releases](https://github.com/ponchannnn/remote-view/releases/latest) から `remote-view-sender-setup.exe` をダウンロードして実行する。署名していないため Windows の警告が出たら、「詳細情報」→「実行」を選ぶ
2. RPi のセットアップで表示された**接続コード**を貼り付けて Enter を押す
3. ファイアウォールの確認画面が出たら**「許可」を押す**

「完了」と出れば終わり。次のことをまとめて行っている。

- 設定ファイルを `%ProgramData%\remote-view\sender.toml` に置き、自分と管理者だけが読めるようにする
- 常駐を登録して起動し、サーバーに接続できたかを確かめる

receiver の一覧には、この PC のコンピューター名が出る。変えるときは、設定ファイルに `name = "メインPC"` の行を足す。

v0.2.0 以降は、新しい Release が出ると自動で更新される（[docs/release.md](release.md)）。手動で更新するときは、新しいセットアップを実行する。**すでにある設定は変えない。** 接続先や token を変えるときは `%ProgramData%\remote-view\sender.toml` を直接編集する。次に接続し直すときに反映される。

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
| 新しい Release | 視聴が終わるのを待って更新する。サーバーに登録できなければ旧版に戻す |
| プロセスの異常終了 | タスクスケジューラが1分以内に起動し直す |
| 内部の panic | ログに残し、5秒後に内部で作り直す |
| 回線断、IP アドレスの変更 | 最長75秒で気づき、1〜60秒の間隔で再接続を繰り返す |

タスク `remote-view-sender` が1分ごとに launcher の起動を試み（launcher が sender を動かす）、動作中なら何もしない。Windows サービスはデスクトップの画面を取得できないため使わない。

## 制約

- **ログオンするまで視聴できない。** 停電や Windows Update による再起動の後も同じ。
- **PC がスリープしている間は接続できない。** 電源設定でスリープを無効にしておく。視聴中だけは、sender がスリープと画面の消灯を防ぐ。
- ロック画面や UAC の確認画面は、Windows の制限で映らないことがある。

## アンインストール

Windows の「設定」→「アプリ」→「インストールされているアプリ」で「Remote View（送信側）」を選ぶ。

設定ファイル（`%ProgramData%\remote-view`）とログ（`%LOCALAPPDATA%\remote-view`）は残る。不要なら手で消す。

## 自分でビルドする

[README](../README.md) のビルド準備を済ませ、リポジトリのルートで実行する。

```powershell
powershell -ExecutionPolicy Bypass -File sender\scripts\package.ps1
```

`sender/target/remote-view-sender-setup.exe` ができる。

`sender/sender.example.toml` を `sender/sender.toml` にコピーして接続先と token を書いておくと、それが中に入り、接続コードを貼らずに済む。この場合の exe と zip は **token を含む**ので、他人に渡したり公開の場所に置いたりしない（git には入らない）。
