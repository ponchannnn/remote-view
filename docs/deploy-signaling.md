# signaling のデプロイ（Raspberry Pi 5 / Ubuntu Server）

```
sender / receiver --wss--> Cloudflare --Tunnel--> cloudflared (RPi) --> 127.0.0.1:18080
```

RPi のポートは開放しない。映像と音声は P2P で流れ、Cloudflare は通らない。

TLS は Cloudflare で終端されるため、Cloudflare からは token と SDP が見える。

## セットアップ

Cloudflare で DNS を管理しているドメインが必要。RPi（64ビット）で次の1行を実行する。

```sh
curl -fsSL https://github.com/ponchannnn/remote-view/releases/latest/download/setup-rpi.sh | sudo bash
```

聞かれるのは、公開するホスト名（例 `rv.example.com`）だけ。Cloudflare にログインしていなければ、表示された URL をブラウザで開いて許可する。

最後に**接続コード**が表示される。sender と receiver のセットアップに貼り付ける。token と同じ秘密情報なので、他人に見せない。

次のことをまとめて行っている。

- バイナリを取得し、署名を検証して `/usr/local/bin` に置く
- 空いているポート（18080 から順に探す）と token を決め、`/etc/remote-view/signaling.env` に書く
- systemd に登録して起動する。新しい版が動かなければ、前の版に戻す
- Cloudflare Tunnel で公開する
  - cloudflared がなければ入れて、Tunnel を作る
  - `config.yml` で運用中なら、控えを取って1件だけ足し、cloudflared を再起動する（ほかのサービスも数秒途切れる）
  - 管理画面で運用中なら、入力する値を表示する

**何度実行してもよい。** 既存の token とポートは変えず、公開済みなら Tunnel にも触れない。更新するとき、接続コードをもう一度見たいとき、途中で止まったときは、同じコマンドを実行する。この Tunnel 経由の SSH で作業していると、cloudflared の再起動で切れることがある。つなぎ直してもう一度実行すればよい。ホスト名を変えるときは `sudo bash -s -- --hostname <ホスト名>` で実行する（古いホスト名の設定は残る）。

注意：
- Cloudflare Access など、ブラウザでのログインを要求する保護はこのホスト名に付けない（WebSocket 接続が通らなくなる）。
- Cloudflare 側のメンテナンスなどで WebSocket は切れることがある。確立済みの P2P には影響せず、sender は自動で再接続する。

## 運用

- ログ：`journalctl -u remote-view-signaling -f`
  - `session ...: Some("<receiver>") -> "<sender>"`：視聴の開始要求。覚えがなければ token を変える
  - `registration rejected from "<IP アドレス>"`：認証の失敗
- 設定：`/etc/remote-view/signaling.env`。変えたら `sudo systemctl restart remote-view-signaling`

| 環境変数 | 必須 | 説明 |
|---|---|---|
| `REMOTE_VIEW_TOKEN` | ✓ | 事前共有 token。32文字以上 |
| `REMOTE_VIEW_LISTEN` | | 待ち受けアドレス。既定は `127.0.0.1:8080`。ポートを変えたら Tunnel の転送先も変える |

- token の変更：env ファイルを書き換えて再起動し、セットアップをもう一度実行して新しい接続コードを表示する。sender と receiver にも入れ直す
- アンインストール：設定と Tunnel は残る

```sh
curl -fsSL https://github.com/ponchannnn/remote-view/releases/latest/download/setup-rpi.sh | sudo bash -s -- --uninstall
```

## 自分でビルドして手動で設定する

### 1. ビルド

#### Pi 上でビルドする（推奨）

[rustup](https://rustup.rs/) と `build-essential` を入れたうえで：

```sh
cd signaling
cargo build --release
sudo install -m 755 target/release/remote-view-signaling /usr/local/bin/
```

#### Windows からクロスコンパイルする

リンカとして zig を使う（[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)）。

```sh
rustup target add aarch64-unknown-linux-gnu
pip install ziglang cargo-zigbuild
cd signaling
# 末尾は glibc の下限。Pi 側の `ldd --version` 以下にする
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.35
scp target/aarch64-unknown-linux-gnu/release/remote-view-signaling <user>@<pi>:
```

`Failed to find zig` になる場合は、環境変数 `CARGO_ZIGBUILD_ZIG_PATH` に `<Python の site-packages>/ziglang/zig.exe` を指定する。

Pi 側で `sudo install -m 755 remote-view-signaling /usr/local/bin/`。

### 2. サービス登録

```sh
sudo mkdir -p /etc/remote-view
echo "REMOTE_VIEW_TOKEN=$(openssl rand -hex 32)" | sudo install -m 600 /dev/stdin /etc/remote-view/signaling.env
sudo cp signaling/deploy/remote-view-signaling.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now remote-view-signaling
curl http://127.0.0.1:8080/healthz   # ok
```

生成した token は sender と receiver にも設定する（`sudo cat /etc/remote-view/signaling.env`）。

### 3. Cloudflare Tunnel

以下の `rv.example.com` は使うホスト名に置き換える。

```sh
sudo mkdir -p --mode=0755 /usr/share/keyrings
curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg | sudo tee /usr/share/keyrings/cloudflare-main.gpg >/dev/null
echo "deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main" | sudo tee /etc/apt/sources.list.d/cloudflared.list
sudo apt-get update && sudo apt-get install cloudflared

cloudflared tunnel login              # 表示された URL をブラウザで開いて認可する
cloudflared tunnel create remote-view # Tunnel の UUID が表示される
cloudflared tunnel route dns remote-view rv.example.com
```

`~/.cloudflared/config.yml` を作る：

```yaml
tunnel: <UUID>
credentials-file: /home/<USER>/.cloudflared/<UUID>.json

ingress:
  - hostname: rv.example.com
    service: http://localhost:8080
  - service: http_status:404
```

```sh
cloudflared tunnel ingress validate
sudo cloudflared --config /home/<USER>/.cloudflared/config.yml service install
sudo systemctl start cloudflared
```

別の端末から `curl https://rv.example.com/healthz` が `ok` を返せば完了。sender と receiver の接続先は `wss://rv.example.com/ws`。

出典：[Create a locally-managed tunnel](https://developers.cloudflare.com/tunnel/advanced/local-management/create-local-tunnel) / [Run as a service on Linux](https://developers.cloudflare.com/tunnel/features/locally-managed-tunnels/as-a-service/linux/) / [WebSockets](https://developers.cloudflare.com/network/websockets/)
