#!/usr/bin/env bash
# signaling サーバーのセットアップ。何度実行してもよく、既存の token とポートは変えない。
#
#   curl -fsSL https://github.com/ponchannnn/remote-view/releases/latest/download/setup-rpi.sh | sudo bash
#
# オプション（`sudo bash -s -- <オプション>`）：
#   --hostname <ホスト名>   公開するホスト名。省略すると画面で聞く
#   --uninstall             サーバーを消す。設定と Tunnel は残す

set -Eeuo pipefail

RELEASE_URL=${REMOTE_VIEW_RELEASE_URL:-https://github.com/ponchannnn/remote-view/releases/latest/download}
# sender/src/update.rs と同じ公開鍵。
PUBLIC_KEY=${REMOTE_VIEW_PUBLIC_KEY:-4GYBTTfBgFWEnIEFmS6k5Zp/Rc3nr7NQU7Bu+xPu0ag=}
# 試験で、公開 URL の確認先を差し替えるために使う。
read -ra CURL_ARGS <<<"${REMOTE_VIEW_CURL_ARGS:-}"

SERVICE=remote-view-signaling
BINARY=/usr/local/bin/$SERVICE
UNIT=/etc/systemd/system/$SERVICE.service
CONFIG_DIR=/etc/remote-view
ENV_FILE=$CONFIG_DIR/signaling.env
HOSTNAME_FILE=$CONFIG_DIR/hostname
TUNNEL_CONFIG=/etc/cloudflared/config.yml
TUNNEL_CREDENTIALS=/etc/cloudflared/remote-view.json

STEP=準備
WORK=

step() {
    STEP=$1
    echo "==> $1"
}

die() {
    trap - ERR
    printf '\nエラー（%s）：%s\n' "$STEP" "$1" >&2
    echo '直してから、同じコマンドをもう一度実行してください。続きから行います。' >&2
    exit 1
}

# 結果は ANSWER に入れる。標準入力はスクリプト自体に使われているので、端末から直接読む。
ask() {
    { read -r -p "$1" ANSWER </dev/tty; } 2>/dev/tty || die '入力を受け取れません。端末から実行してください。'
}

check_requirements() {
    [ "$EUID" -eq 0 ] || die 'sudo を付けて実行してください。'
    [ "$(uname -m)" = aarch64 ] || die "64ビットの ARM 用です（この機械は $(uname -m)）。"
    local command
    for command in systemctl curl openssl python3 ss tar; do
        command -v "$command" >/dev/null || die "$command がありません。apt などで入れてください。"
    done
}

# ── サーバー ──

download() {
    curl -fsSL --retry 3 --max-time 300 -o "$WORK/$1" "$RELEASE_URL/$1" ||
        die "$1 をダウンロードできません。"
}

fetch_release() {
    step 'ダウンロードと検証'
    download update.json
    download update.json.sig
    # Ed25519 の公開鍵を PEM にする。前半は鍵の種類を示す固定の値。
    printf -- '-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA%s\n-----END PUBLIC KEY-----\n' \
        "$PUBLIC_KEY" >"$WORK/key.pem"
    openssl pkeyutl -verify -pubin -inkey "$WORK/key.pem" -rawin \
        -in "$WORK/update.json" -sigfile "$WORK/update.json.sig" >/dev/null 2>&1 ||
        die '署名が正しくありません。ダウンロードしたものは使いません。'

    local name sha256
    read -r name sha256 < <(python3 - "$WORK/update.json" <<'PY'
import json, sys
package = json.load(open(sys.argv[1]))["signaling"]
print(package["name"], package["sha256"])
PY
    )
    [[ $name =~ ^[A-Za-z0-9._-]+$ ]] || die '更新情報の内容が正しくありません。'
    download "$name"
    echo "$sha256  $WORK/$name" | sha256sum --check --status || die "$name が壊れています。"
    tar -xzf "$WORK/$name" -C "$WORK" "$SERVICE" "$SERVICE.service"
}

read_env() {
    sed -n "s/^$1=//p" "$ENV_FILE" | tail -1 | tr -d "\"'"
}

prepare_config() {
    step '設定'
    mkdir -p "$CONFIG_DIR"
    if [ -f "$ENV_FILE" ]; then
        echo "既存の設定をそのまま使います: $ENV_FILE"
    else
        local port
        for ((port = 18080; port < 18180; port++)); do
            [ -n "$(ss -Hltn "sport = :$port")" ] || break
        done
        # 書いている途中のものを、他のユーザーに読まれたり使われたりしないようにする。
        (umask 077 && printf 'REMOTE_VIEW_TOKEN=%s\nREMOTE_VIEW_LISTEN=127.0.0.1:%s\n' \
            "$(openssl rand -hex 32)" "$port" >"$ENV_FILE.new")
        mv "$ENV_FILE.new" "$ENV_FILE"
    fi
    TOKEN=$(read_env REMOTE_VIEW_TOKEN)
    [ "${#TOKEN}" -ge 32 ] || die "$ENV_FILE の REMOTE_VIEW_TOKEN が32文字未満です。"
    LISTEN=$(read_env REMOTE_VIEW_LISTEN)
    LISTEN=${LISTEN:-127.0.0.1:8080}
    PORT=${LISTEN##*:}
}

is_healthy() {
    [ "$(curl -fsS --max-time 3 "http://127.0.0.1:$PORT/healthz" 2>/dev/null)" = ok ]
}

wait_until() {
    local deadline=$((SECONDS + $1))
    shift
    while ((SECONDS < deadline)); do
        "$@" && return
        sleep 1
    done
    return 1
}

install_service() {
    step 'サーバーの起動'
    if cmp -s "$WORK/$SERVICE" "$BINARY" && cmp -s "$WORK/$SERVICE.service" "$UNIT" && is_healthy; then
        echo '最新の版が動いています。'
        return
    fi
    local file
    for file in "$BINARY" "$UNIT"; do
        [ ! -f "$file" ] || cp -p "$file" "$WORK/old-${file##*/}"
    done
    # 動作中の実行ファイルは上書きできないが、置き換えることはできる。
    install -m 755 "$WORK/$SERVICE" "$BINARY.new"
    mv "$BINARY.new" "$BINARY"
    install -m 644 "$WORK/$SERVICE.service" "$UNIT"
    systemctl daemon-reload
    systemctl enable --quiet "$SERVICE"
    systemctl restart "$SERVICE"
    wait_until 15 is_healthy && return

    journalctl -u "$SERVICE" -n 10 --no-pager >&2 || true
    if [ -f "$WORK/old-$SERVICE" ]; then
        cp -p "$WORK/old-$SERVICE" "$BINARY.new"
        mv "$BINARY.new" "$BINARY"
        [ ! -f "$WORK/old-$SERVICE.service" ] || cp -p "$WORK/old-$SERVICE.service" "$UNIT"
        systemctl daemon-reload
        systemctl restart "$SERVICE"
        die 'サーバーが応答しないため、前の版に戻しました。'
    fi
    die 'サーバーが応答しません。上のログを確認してください。'
}

# ── Cloudflare Tunnel ──

choose_hostname() {
    step '公開するホスト名'
    PUBLIC_HOST=${1:-}
    if [ -z "$PUBLIC_HOST" ] && [ -f "$HOSTNAME_FILE" ]; then
        PUBLIC_HOST=$(<"$HOSTNAME_FILE")
    fi
    if [ -z "$PUBLIC_HOST" ]; then
        echo 'Cloudflare で管理しているドメインのホスト名を入力します（例 rv.example.com）。'
        echo 'すでに公開済みなら、そのホスト名を入力してください。'
        ask 'ホスト名: '
        PUBLIC_HOST=$ANSWER
    fi
    PUBLIC_HOST=${PUBLIC_HOST#*://}
    PUBLIC_HOST=${PUBLIC_HOST%%/*}
    PUBLIC_HOST=${PUBLIC_HOST,,}
    [[ $PUBLIC_HOST =~ ^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}$ ]] ||
        die 'ホスト名の形式が正しくありません。'
}

# DNS の登録前に家庭内の DNS に問い合わせると、「存在しない」という結果がしばらく残ってしまう。
is_public() {
    [ "$(curl -fsS --max-time 10 --doh-url https://1.1.1.1/dns-query "${CURL_ARGS[@]}" \
        "https://$PUBLIC_HOST/healthz" 2>/dev/null)" = ok ]
}

show_dashboard_steps() {
    cat <<TEXT

この Tunnel は Cloudflare の管理画面で設定されています。ブラウザで次のように追加してください。

  1. 管理画面でこの Tunnel を開き、公開するホスト名（Published application）を追加する
  2. ホスト名：$PUBLIC_HOST
  3. サービス：種類は HTTP、URL は localhost:$PORT

このホスト名には、Access のログイン保護を付けないでください。
TEXT
    while true; do
        ask '追加したら Enter を押してください: '
        if wait_until 20 is_public; then return; fi
        echo "https://$PUBLIC_HOST/healthz がまだ応答しません。設定を確認してください（やめるときは Ctrl+C）。"
    done
}

# 端末のユーザーで設定していることもあるので、その場所も探す。
find_origin_cert() {
    local dir home=''
    [ -z "${SUDO_USER:-}" ] || home=$(getent passwd "$SUDO_USER" | cut -d: -f6)
    for dir in "$HOME/.cloudflared" "$home/.cloudflared" "$(dirname "$1")" /usr/local/etc/cloudflared; do
        if [ -f "$dir/cert.pem" ]; then
            echo "$dir/cert.pem"
            return
        fi
    done
}

log_in() {
    ORIGIN_CERT=$(find_origin_cert "$1")
    [ -z "$ORIGIN_CERT" ] || return 0
    echo '次に表示される URL をブラウザで開き、使うドメインを選んで許可してください。'
    cloudflared tunnel login || die 'Cloudflare にログインできませんでした。'
    ORIGIN_CERT=$(find_origin_cert "$1")
    [ -n "$ORIGIN_CERT" ] || die 'ログインの結果（cert.pem）が見つかりません。'
}

install_cloudflared() {
    step 'cloudflared のインストール'
    install -d -m 755 /usr/share/keyrings
    curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg \
        -o /usr/share/keyrings/cloudflare-main.gpg
    echo 'deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main' \
        >/etc/apt/sources.list.d/cloudflared.list
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq cloudflared >/dev/null
}

create_tunnel() {
    step 'Tunnel の作成'
    mkdir -p /etc/cloudflared
    log_in "$TUNNEL_CONFIG"
    if [ ! -f "$TUNNEL_CREDENTIALS" ]; then
        # 同じ名前の Tunnel が別の機械で使われていることがある。
        cloudflared --origincert "$ORIGIN_CERT" tunnel create \
            --credentials-file "$TUNNEL_CREDENTIALS" "remote-view-$(hostname)-$(openssl rand -hex 3)" ||
            die 'Tunnel を作成できませんでした。'
        chmod 600 "$TUNNEL_CREDENTIALS"
    fi
    local id
    id=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["TunnelID"])' "$TUNNEL_CREDENTIALS")
    printf 'tunnel: %s\ncredentials-file: %s\n\ningress:\n  - service: http_status:404\n' \
        "$id" "$TUNNEL_CREDENTIALS" >"$TUNNEL_CONFIG.new"
    mv "$TUNNEL_CONFIG.new" "$TUNNEL_CONFIG"
}

# $1 の ingress の先頭に1件足したものを $2 に書く。ほかの行は1文字も変えない。
# 先頭に置くのは、既存の *.example.com のような指定に先に当てはまるのを防ぐため。
add_ingress() {
    python3 - "$1" "$2" "$PUBLIC_HOST" "http://localhost:$PORT" <<'PY'
import re, sys

source, target, host, service = sys.argv[1:]
lines = open(source, encoding="utf-8").read().splitlines(keepends=True)
value = r"""\s*["']?([^"'\s#]+)["']?\s*(?:#.*)?$"""
start = next((i for i, line in enumerate(lines) if re.match(r"ingress:\s*(#.*)?$", line)), None)
if start is None:
    sys.exit("ingress の一覧がありません")

items = []  # 各項目の行番号の範囲
indent = None
end = len(lines)
for i in range(start + 1, len(lines)):
    text = lines[i]
    if not text.strip() or text.lstrip().startswith("#"):
        continue
    width = len(text) - len(text.lstrip())
    is_item = text.lstrip().startswith("- ")
    if indent is None:
        if not is_item:
            break
        indent = width
    if width < indent or (width == indent and not is_item):
        end = i
        break
    if width == indent:
        items.append(i)
if not items:
    sys.exit("ingress の一覧を読み取れません")

for i, first in enumerate(items):
    block = lines[first:items[i + 1] if i + 1 < len(items) else end]
    fields = {}
    for text in block:
        match = re.match(r"[\s-]*(hostname|service):" + value, text)
        if match:
            fields.setdefault(match[1], match[2])
    if fields.get("hostname", "").lower() == host:
        if fields.get("service") in (service, service.replace("localhost", "127.0.0.1")):
            sys.exit(3)  # 設定済み
        sys.exit(f"{host} は、すでに {fields.get('service')} に使われています")

pad = " " * indent
lines[items[0]:items[0]] = [f"{pad}- hostname: {host}\n", f"{pad}  service: {service}\n"]
open(target, "w", encoding="utf-8").writelines(lines)
PY
}

route_dns() {
    step 'DNS の登録'
    local tunnel output
    tunnel=$(sed -nE "s/^tunnel:[[:space:]]*[\"']?([^\"'[:space:]#]+).*/\1/p" "$1" | head -1)
    [ -n "$tunnel" ] || die "$1 に tunnel の指定がありません。"
    log_in "$1"
    output=$(cloudflared --origincert "$ORIGIN_CERT" tunnel route dns "$tunnel" "$PUBLIC_HOST" 2>&1) || {
        echo "$output" >&2
        die "DNS に登録できません。$PUBLIC_HOST がほかの用途で登録済みなら、別のホスト名を使うか、管理画面で消してください。"
    }
    echo "$output"
    # ログインしたドメインが違うと、cloudflared はそのドメインを後ろに付けて登録する。
    if grep -qiE "${PUBLIC_HOST//./\\.}\.[a-z0-9]" <<<"$output"; then
        die "ログイン中の Cloudflare のドメインが違うため、上の名前で登録されました。管理画面でその DNS レコードを消し、$ORIGIN_CERT を退避してからやり直してください。"
    fi
}

configure_tunnel() {
    local config=$1 has_service=$2 result=0
    step 'Tunnel の設定'
    [ -f "$config" ] || die "Tunnel の設定ファイルが見つかりません: $config"
    add_ingress "$config" "$WORK/config.yml" || result=$?
    case $result in
        0)
            cloudflared --config "$WORK/config.yml" tunnel ingress validate >"$WORK/validate" 2>&1 || {
                cat "$WORK/validate" >&2
                die '設定の検証に失敗しました。元の設定は変えていません。'
            }
            route_dns "$config"
            step 'Tunnel の反映'
            local backup
            backup=$config.$(date +%Y%m%d-%H%M%S).bak
            cp -p "$config" "$backup"
            # 所有者と権限を変えないよう、中身だけを書き換える。
            cat "$WORK/config.yml" >"$config"
            echo "元の設定の控え: $backup"
            ;;
        3)
            echo '設定済みです。'
            route_dns "$config"
            ;;
        *) die "$config を自動で変更できません。ingress に $PUBLIC_HOST と http://localhost:$PORT を手で足してください。" ;;
    esac

    if [ "$has_service" = no ]; then
        cloudflared --config "$config" service install || die 'cloudflared を常駐させられませんでした。'
    else
        echo 'cloudflared を再起動します（公開中のほかのサービスも数秒途切れます）。'
        if ! systemctl restart cloudflared || ! { sleep 3 && systemctl is-active --quiet cloudflared; }; then
            if [ -n "${backup:-}" ]; then
                cat "$backup" >"$config"
                systemctl restart cloudflared || true
                die 'cloudflared が起動しないため、元の設定に戻しました。'
            fi
            die 'cloudflared が起動しません。journalctl -u cloudflared を確認してください。'
        fi
    fi
}

publish() {
    if is_public; then
        echo '公開済みです。Tunnel の設定は変えません。'
        return
    fi
    local command config=$TUNNEL_CONFIG has_service=no
    if systemctl cat cloudflared.service >/dev/null 2>&1; then
        has_service=yes
        # 表示すると Tunnel の token が見えてしまうので、中で調べるだけにする。
        command=$(systemctl cat cloudflared.service)
        if grep -qE -- '--token|TUNNEL_TOKEN' <<<"$command"; then
            show_dashboard_steps
            return
        fi
        config=$(sed -nE 's/^ExecStart=.*--config[= ]([^ ]+).*/\1/p' <<<"$command" | tail -1)
        config=${config:-$TUNNEL_CONFIG}
    else
        command -v cloudflared >/dev/null || install_cloudflared
        [ -f "$config" ] || create_tunnel
    fi
    configure_tunnel "$config" "$has_service"

    step '公開の確認'
    wait_until 60 is_public ||
        die "https://$PUBLIC_HOST/healthz が応答しません。DNS の反映待ちなら、数分後にもう一度実行してください。Access のログイン保護がかかっていないかも確認してください。"
}

# 形式は docs/protocol.md。
connection_code() {
    local payload body checksum
    payload="wss://$PUBLIC_HOST/ws"$'\n'"$TOKEN"
    body=$(printf '%s' "$payload" | base64 -w0 | tr '+/' '-_' | tr -d '=')
    checksum=$(printf '%s' "$payload" | sha256sum | cut -c1-8)
    echo "rv1.$body.$checksum"
}

uninstall() {
    step 'アンインストール'
    systemctl disable --now "$SERVICE" 2>/dev/null || true
    rm -f "$UNIT" "$BINARY"
    systemctl daemon-reload
    cat <<TEXT
サーバーを消しました。次のものは残しています。不要なら手で消してください。
  - 設定と token: $CONFIG_DIR
  - Cloudflare Tunnel の設定と DNS のレコード
TEXT
}

main() {
    local host='' is_uninstall=no
    while [ $# -gt 0 ]; do
        case $1 in
            --hostname)
                [ $# -ge 2 ] || die '--hostname の後にホスト名が必要です。'
                host=$2
                shift
                ;;
            --uninstall) is_uninstall=yes ;;
            *) die "不明なオプションです: $1" ;;
        esac
        shift
    done
    check_requirements
    if [ "$is_uninstall" = yes ]; then
        uninstall
        return
    fi

    WORK=$(mktemp -d)
    trap 'rm -rf "$WORK"' EXIT
    fetch_release
    prepare_config
    install_service
    choose_hostname "$host"
    publish
    echo "$PUBLIC_HOST" >"$HOSTNAME_FILE"
    cat <<TEXT

完了しました。次の接続コードを、送信側と受信側のセットアップに貼り付けてください。

$(connection_code)

知っている人は画面を見られます。他人に見せないでください。
もう一度表示するには、同じコマンドを実行します。
TEXT
}

trap 'die "想定外のエラーです（$LINENO 行目）。"' ERR
# 途中までしかダウンロードできなかったときに実行されないよう、最後に1行で呼び出す。
main "$@" </dev/null
