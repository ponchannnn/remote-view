# リリースと自動更新

## 新しい版を出す

1. `sender/Cargo.toml` と `receiver/package.json` の `version` を同じ値に上げ、`main` にマージする（`cargo build` と `npm install` でロックファイルも更新する）
2. tag を push する

```sh
git switch main && git pull
git tag v0.2.0 && git push origin v0.2.0
```

GitHub Actions がビルドして署名し、Release に載せる。tag と版が違えば失敗する。

- Actions のビルドには `sender.toml` がないので、配布物に接続先や token は入らない。**手元で作った exe と zip は token を含むことがあるため、Release に載せない。**
- signaling は自動では更新されない。変えたときは、RPi で[セットアップ](deploy-signaling.md)をもう一度実行する。
- `setup-rpi.sh` は PR ごとに ARM の Linux で試験する（`test-setup-rpi.yml`）。

## 各端末の動き

| | 確認 | 適用 |
|---|---|---|
| sender | 起動の1分後と、その後6時間ごと | 自動。視聴中は終わるまで待つ |
| receiver | 起動時と、その後6時間ごと | 「更新」ボタンを押したときだけ |

どちらも設定ファイルには触れない。

### sender の入れ替え

タスクは `remote-view-launcher.exe` を起動し、launcher が sender を動かす。

1. sender が新版を取得し、検証して `update\staged` に置き、視聴が終わったら終了する
2. launcher が旧版を `update\previous` に退避し、新版に入れ替えて起動する
3. 5分以内にサーバーへ登録できれば確定する。できなければ旧版に戻し、その版は24時間試さない

途中で電源が切れても、次の起動で続きから行う。経過は `%LOCALAPPDATA%\remote-view\logs\launcher.txt` に残る。

launcher と、タスクの登録内容は自動では更新されない。変えたときは、新しい `remote-view-sender-setup.exe` を実行する。

## 署名

`update.json` に版と各ファイルの SHA-256 を書き、Ed25519 で署名する。各端末は組み込みの公開鍵で検証し、今より新しい版だけを受け入れる。Release を書き換えられても、秘密鍵がなければ更新は適用されない。

- 秘密鍵は、GitHub の `release` 環境の secret `UPDATE_SIGNING_KEY` にある。`v*` の tag で動く workflow だけが読める。GitHub から取り出すことはできないため、**控えをリポジトリの外に保管する**
- 秘密鍵をなくすと、既存の端末は自動更新できなくなる。漏れたときも含め、新しい鍵を作って `sender/src/update.rs`、`receiver/src/updater.js`、`signaling/deploy/setup-rpi.sh` の公開鍵、`docs/update-example/` を差し替え、各端末に手動で入れ直す

## 片側だけ新しくなったとき

[protocol.md](protocol.md#互換性) を参照。
