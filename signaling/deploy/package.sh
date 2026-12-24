#!/usr/bin/env bash
# Release に載せるファイルを target/dist に作る。aarch64 の Linux で実行する。
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked
rm -rf target/dist
mkdir -p target/dist
tar -czf target/dist/remote-view-signaling-aarch64.tar.gz --owner=0 --group=0 \
    -C target/release remote-view-signaling \
    -C "$PWD/deploy" remote-view-signaling.service
cp deploy/setup-rpi.sh target/dist/
