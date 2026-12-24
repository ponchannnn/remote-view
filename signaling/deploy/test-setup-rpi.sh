#!/usr/bin/env bash
# setup-rpi.sh の試験。/etc や systemd を書き換えるので、使い捨ての環境（GitHub Actions）だけで動かす。
#
# サーバーと systemd は本物。Cloudflare にログインが要る操作だけ、偽の cloudflared に置き換える。
# shellcheck disable=SC2015 # fail は必ず終了するので、A && B || fail でよい
set -euo pipefail
[ -n "${CI:-}" ] || { echo 'GitHub Actions で実行してください' >&2; exit 1; }

DEPLOY=$(cd "$(dirname "$0")" && pwd)
REPO=$DEPLOY/../..
T=$(mktemp -d)
HOST=rv.example.com
CONFIG=/etc/cloudflared/config.yml
ENV_FILE=/etc/remote-view/signaling.env
PIDS=()
trap 'kill "${PIDS[@]}" 2>/dev/null || true' EXIT

fail() {
    echo "FAILED: $1" >&2
    [ ! -f "$T/out" ] || cat "$T/out" >&2
    exit 1
}
ok() { echo "ok - $1"; }
has() { grep -qF -- "$1" "$T/out" || fail "出力に「$1」がない"; }
lacks() { ! grep -qF -- "$1" "$T/out" || fail "出力に「$1」がある"; }
setup() { timeout 90 bash -s -- "$@" <"$DEPLOY/setup-rpi.sh" >"$T/out" 2>&1; }
setup_fails() { ! setup "$@" || fail '失敗するはずが成功した'; }
code() { grep -m1 '^rv1\.' "$T/out"; }
token() { sed -n 's/^REMOTE_VIEW_TOKEN=//p' "$ENV_FILE"; }

# ── 配布ファイル ──
openssl genpkey -algorithm ed25519 -out "$T/key.pem"
REMOTE_VIEW_PUBLIC_KEY=$(openssl pkey -in "$T/key.pem" -pubout -outform DER | tail -c 32 | base64)
publish_release() {
    : >"$T/dist/remote-view-sender.zip"
    : >"$T/dist/remote-view-receiver-setup-9.9.9.exe"
    UPDATE_SIGNING_KEY=$(<"$T/key.pem") node "$REPO/scripts/sign-release.mjs" 9.9.9 "$T/dist"
}
mkdir "$T/dist"
cp "$DEPLOY"/../target/dist/* "$T/dist/"
publish_release
python3 -m http.server 18900 --bind 127.0.0.1 --directory "$T/dist" >/dev/null 2>&1 &
PIDS+=($!)

# ── Cloudflare の代わり：config.yml か管理画面（$T/dashboard）の転送先に中継する ──
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=$HOST" \
    -keyout "$T/tls.key" -out "$T/tls.crt" 2>/dev/null
cat >"$T/edge.py" <<'PY'
import http.server, re, ssl, sys, urllib.request

root, config = sys.argv[1:]

class Edge(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        text = ""
        for name in (config, root + "/dashboard"):
            try:
                text += open(name).read()
            except OSError:
                pass
        host = re.escape(self.headers["Host"])
        match = re.search(rf"hostname: {host}\n\s+service: (\S+)", text)
        try:
            body = urllib.request.urlopen(match[1] + self.path, timeout=2).read()
            self.send_response(200)
        except Exception:
            body = b"error"
            self.send_response(502)
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 18943), Edge)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(root + "/tls.crt", root + "/tls.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
PY
python3 "$T/edge.py" "$T" "$CONFIG" &
PIDS+=($!)

export REMOTE_VIEW_PUBLIC_KEY REMOTE_VIEW_RELEASE_URL=http://127.0.0.1:18900
export REMOTE_VIEW_CURL_ARGS="--insecure --connect-to ::127.0.0.1:18943"
sleep 1

# ── 本物の cloudflared で、使っているオプションが通ることを確かめる ──
(
    # 最後の行（main の呼び出し）を除いて、関数だけを読み込む。
    # shellcheck source=/dev/null
    source <(sed '$d' "$DEPLOY/setup-rpi.sh")
    install_cloudflared
) >"$T/out" 2>&1 || fail 'cloudflared のインストール'
REAL=$(command -v cloudflared)
"$REAL" --origincert "$T/none.pem" tunnel route dns x "$HOST" >"$T/out" 2>&1 && fail 'cert なしで成功した'
has "$T/none.pem"
"$REAL" tunnel create --help >"$T/out" 2>&1
has '--credentials-file'
mkdir -p /etc/cloudflared
printf 'tunnel: 11111111-2222-3333-4444-555555555555\ncredentials-file: /none.json\ningress:\n  - service: http_status:404\n' >"$CONFIG"
timeout 20 "$REAL" --config "$CONFIG" service install >"$T/out" 2>&1 || true
systemctl cat cloudflared.service >"$T/out"
has "--config $CONFIG"
timeout 20 "$REAL" service uninstall >/dev/null 2>&1 || true
rm -rf /etc/cloudflared /etc/systemd/system/cloudflared*
systemctl daemon-reload
time curl -sv --max-time 10 --doh-url https://1.1.1.1/dns-query --insecure --connect-to ::127.0.0.1:18943 "https://$HOST/healthz" || true
ok 'cloudflared を導入でき、オプションが通る'

cat >/usr/local/bin/cloudflared <<STUB
#!/usr/bin/env bash
echo "\$*" >>"$T/calls"
case "\$*" in
    *'tunnel login') mkdir -p "\$HOME/.cloudflared" && echo cert >"\$HOME/.cloudflared/cert.pem" ;;
    *'tunnel create'*)
        while [ "\$1" != --credentials-file ]; do shift; done
        echo '{"TunnelID":"11111111-2222-3333-4444-555555555555"}' >"\$2" ;;
    *'tunnel route dns'*) cat "$T/dns" 2>/dev/null || echo "INF Added CNAME $HOST which will route to this tunnel" ;;
    *'ingress validate') exec "$REAL" "\$@" ;;
    *'service install')
        printf '[Service]\nExecStart=/usr/local/bin/cloudflared --no-autoupdate --config $CONFIG tunnel run\n' >/etc/systemd/system/cloudflared.service
        systemctl daemon-reload && systemctl start cloudflared ;;
    *'tunnel run') [ ! -f "$T/broken-tunnel" ] || exit 1; exec sleep infinity ;;
    *) exit 1 ;;
esac
STUB
chmod +x /usr/local/bin/cloudflared

# ── 試験 ──
printf '{"version":"9.9.9"}' >"$T/tampered"
cp "$T/dist/update.json" "$T/update.json"
cp "$T/tampered" "$T/dist/update.json"
setup_fails --hostname "$HOST"
has '署名が正しくありません'
[ ! -e /usr/local/bin/remote-view-signaling ] && [ ! -e "$ENV_FILE" ] || fail '検証前に書き込んだ'
cp "$T/update.json" "$T/dist/update.json"
ok '署名が違えば何もしない'

python3 -m http.server 18080 --bind 127.0.0.1 --directory "$T/dist" >/dev/null 2>&1 &
BUSY=$!
PIDS+=("$BUSY")
sleep 1
setup --hostname "https://$HOST/" || fail '新規のセットアップ'
has '完了しました'
grep -q '127.0.0.1:18081$' "$ENV_FILE" || fail '使用中のポートを避けていない'
[ "$(stat -c %a "$ENV_FILE")" = 600 ] || fail 'token を他のユーザーが読める'
systemctl is-enabled --quiet remote-view-signaling || fail '自動起動しない'
[ "$(grep -cF "$(token)" "$T/out")" = 0 ] || fail 'token をそのまま表示した'
FIRST_CODE=$(code)
FIRST_ENV=$(<"$ENV_FILE")
FIRST_CONFIG=$(<"$CONFIG")
ok '何もない状態から、接続コードの表示まで進む'

: >"$T/calls"
setup || fail '再実行'
has '最新の版が動いています'
[ "$(code)" = "$FIRST_CODE" ] && [ "$(<"$ENV_FILE")" = "$FIRST_ENV" ] && [ "$(<"$CONFIG")" = "$FIRST_CONFIG" ] ||
    fail '再実行で設定が変わった'
[ ! -s "$T/calls" ] || fail '公開済みなのに cloudflared を操作した'
ok '再実行しても、ホスト名を聞かず何も変えない'

kill "$BUSY"
cat >"$T/existing.yml" <<'YAML'
# 既存の設定
tunnel: my-tunnel
credentials-file: /etc/cloudflared/my.json # 消さない

ingress:
    # ブログ
    - hostname: "blog.example.com"
      service: http://localhost:3000
      originRequest:
          noTLSVerify: true
    - hostname: '*.example.com'
      service: http://localhost:4000

    - service: http_status:404
warp-routing:
  enabled: false
YAML
use_existing() {
    cp "$T/existing.yml" "$CONFIG"
    rm -f "$CONFIG".*.bak
}
use_existing
printf 'REMOTE_VIEW_TOKEN=0123456789abcdef0123456789abcdef\nREMOTE_VIEW_LISTEN=127.0.0.1:18080\n' >"$ENV_FILE"
systemctl restart remote-view-signaling
setup || fail '既存の Tunnel への追加'
printf '    - hostname: %s\n      service: http://localhost:18080\n' "$HOST" >"$T/added"
diff "$T/existing.yml" "$CONFIG" | sed -n 's/^[<>] //p' >"$T/diff" || true
cmp "$T/added" "$T/diff" || fail '2行を足す以外の変更がある'
cmp "$T/existing.yml" "$CONFIG".*.bak || fail '控えが元と違う'
[ "$(code)" = "$(jq -r .code "$REPO/docs/connection-code-example.json")" ] || fail '接続コードが見本と違う'
ok '既存の Tunnel には2行だけ足し、接続コードは見本と一致する'

use_existing
echo "INF Added CNAME $HOST.other.example which will route to this tunnel" >"$T/dns"
setup_fails
has 'ドメインが違う'
cmp "$T/existing.yml" "$CONFIG" || fail '失敗したのに設定を変えた'
rm "$T/dns"
ok '別のドメインに登録されたら止まる'

sed "s/blog.example.com/$HOST/" "$T/existing.yml" >"$CONFIG"
cp "$CONFIG" "$T/used.yml"
setup_fails
has 'に使われています'
cmp "$T/used.yml" "$CONFIG" || fail '使用中のホスト名の設定を変えた'
ok 'ほかで使っているホスト名は奪わない'

use_existing
touch "$T/broken-tunnel"
setup_fails
has '元の設定に戻しました'
cmp "$T/existing.yml" "$CONFIG" || fail '設定が戻っていない'
rm "$T/broken-tunnel"
ok 'cloudflared が起動しなければ設定を戻す'

use_existing
printf '[Service]\nExecStart=/bin/sleep infinity --token SECRET-TUNNEL-TOKEN\n' >/etc/systemd/system/cloudflared.service
systemctl daemon-reload
(sleep 8; printf 'hostname: %s\n  service: http://localhost:18080\n' "$HOST" >"$T/dashboard") &
(sleep 5; echo; sleep 30) | script -qefc "bash '$DEPLOY/setup-rpi.sh'" /dev/null >"$T/out" 2>&1 || fail '管理画面での運用'
has 'localhost:18080'
has '完了しました'
lacks SECRET-TUNNEL-TOKEN
cmp "$T/existing.yml" "$CONFIG" || fail '管理画面で運用しているのに config.yml を変えた'
ok '管理画面での運用なら、入力する値を示して待つ'

cp /usr/local/bin/remote-view-signaling "$T/good"
mkdir "$T/bad"
printf '#!/bin/sh\nexit 1\n' >"$T/bad/remote-view-signaling"
chmod +x "$T/bad/remote-view-signaling"
cp "$DEPLOY/remote-view-signaling.service" "$T/bad/"
tar -czf "$T/dist/remote-view-signaling-aarch64.tar.gz" -C "$T/bad" remote-view-signaling remote-view-signaling.service
publish_release
setup_fails
has '前の版に戻しました'
cmp "$T/good" /usr/local/bin/remote-view-signaling || fail '前の版に戻っていない'
sleep 2
[ "$(curl -fsS http://127.0.0.1:18080/healthz)" = ok ] || fail '前の版が動いていない'
ok '動かない版なら前の版に戻す'

setup --uninstall || fail 'アンインストール'
[ ! -e /usr/local/bin/remote-view-signaling ] && [ ! -e /etc/systemd/system/remote-view-signaling.service ] ||
    fail 'サーバーが残っている'
[ -f "$ENV_FILE" ] && cmp "$T/existing.yml" "$CONFIG" && systemctl is-active --quiet cloudflared ||
    fail '残すはずのものが消えた'
ok 'アンインストールしても、設定と Tunnel は残る'
