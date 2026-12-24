# signaling のデプロイ（Raspberry Pi 5 / Ubuntu Server）

```
sender / receiver --wss--> Cloudflare --Tunnel--> cloudflared (RPi) --> 127.0.0.1:8080
```

RPi のポートは開放しない。映像と音声は P2P で流れ、Cloudflare は通らない。

TLS は Cloudflare で終端されるため、Cloudflare からは token と SDP が見える。

## 1. ビルド

### Pi 上でビルドする（推奨）

[rustup](https://rustup.rs/) と `build-essential` を入れたうえで：

```sh
cd signaling
cargo build --release
sudo install -m 755 target/release/remote-view-signaling /usr/local/bin/
```

### Windows からクロスコンパイルする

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

## 2. サービス登録

```sh
sudo mkdir -p /etc/remote-view
echo "REMOTE_VIEW_TOKEN=$(openssl rand -hex 32)" | sudo install -m 600 /dev/stdin /etc/remote-view/signaling.env
sudo cp signaling/deploy/remote-view-signaling.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now remote-view-signaling
curl http://127.0.0.1:8080/healthz   # ok
```

生成した token は sender と receiver にも設定する（`sudo cat /etc/remote-view/signaling.env`）。

| 環境変数 | 必須 | 説明 |
|---|---|---|
| `REMOTE_VIEW_TOKEN` | ✓ | 事前共有 token。32文字以上 |
| `REMOTE_VIEW_LISTEN` | | 待ち受けアドレス。既定は `127.0.0.1:8080` |

- ログ：`journalctl -u remote-view-signaling -f`
  - `session ...: Some("<receiver>") -> "<sender>"`：視聴の開始要求。覚えがなければ token を変える
  - `registration rejected from "<IP アドレス>"`：認証の失敗
- 更新：バイナリを差し替えて `sudo systemctl restart remote-view-signaling`
- token の変更：env ファイルを書き換えて再起動し、sender と receiver の設定も変える

## 3. Cloudflare Tunnel

Cloudflare で DNS を管理しているドメインが必要。以下の `rv.example.com` は使うホスト名に置き換える。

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

注意：
- Cloudflare Access など、ブラウザでのログインを要求する保護はこのホスト名に付けない（WebSocket 接続が通らなくなる）。
- Cloudflare 側のメンテナンスなどで WebSocket は切れることがある。確立済みの P2P には影響せず、sender は自動で再接続する。

出典：[Create a locally-managed tunnel](https://developers.cloudflare.com/tunnel/advanced/local-management/create-local-tunnel) / [Run as a service on Linux](https://developers.cloudflare.com/tunnel/features/locally-managed-tunnels/as-a-service/linux/) / [WebSockets](https://developers.cloudflare.com/network/websockets/)
