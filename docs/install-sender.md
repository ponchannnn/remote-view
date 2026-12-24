# sender の常駐

送信側 PC にインストールし、ログオン中は常に動かしておく手順。管理者権限は不要。

## 1. zip を作る（開発用の PC で1回）

[README](../README.md) のビルド準備を済ませておく。

1. `sender/sender.example.toml` を `sender/sender.toml` にコピーし、接続先と token を書き換える
2. リポジトリのルートで実行する

```powershell
powershell -ExecutionPolicy Bypass -File sender\scripts\package.ps1
```

`sender/target/remote-view-sender.zip` ができる。**token が入っている**ので、他人に渡したり公開の場所に置いたりしない（`sender.toml` も zip も git には入らない）。

## 2. 送信側 PC に入れる

zip をコピーして展開し、`setup.cmd` をダブルクリックする。次のことをまとめて行う。

- 設定ファイルを `%ProgramData%\remote-view\sender.toml` に置き、自分と管理者だけが読めるようにする
- ファイアウォールの確認画面を出す（**「許可」を押す**）
- 常駐を登録して起動し、サーバーに接続できたかを表示する

「完了」と出れば終わり。`id` と `name` を省略すると、コンピューター名が receiver の一覧に出る。

zip に設定が入っていなければ、途中でメモ帳が開くので書き換えて閉じる。

v0.2.0 以降は、新しい Release が出ると自動で更新される（[docs/release.md](release.md)）。手動で更新するときも、新しい zip で `setup.cmd` を実行する。**すでにある設定は変えない。** 接続先や token を変えるときは `%ProgramData%\remote-view\sender.toml` を直接編集する。次に接続し直すときに反映される。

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

zip の中の `uninstall.cmd` をダブルクリックする。

設定ファイル（`%ProgramData%\remote-view`）とログ（`%LOCALAPPDATA%\remote-view`）は残る。不要なら手で消す。
