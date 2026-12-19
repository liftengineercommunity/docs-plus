#!/bin/bash
# Apple Silicon の Mac 向けの配布物を target/dist/macos-arm64 に作る（#146）。GitHub には触らない。
# ほかの OS を足すときは、scripts/package-<os>.* で同じように target/dist/<os>-<arch>/ に作り、
# scripts/release-draft.sh <os>-<arch> で同じ Release に載せる
set -euo pipefail
cd "$(dirname "$0")/.."

PLATFORM=macos-arm64
OUT=target/dist/$PLATFORM
APP=target/release/bundle/macos/docs-plus.app
# mac-install.sh と同じ名前にする。版を入れないのは、releases/latest/download の URL を変えないため
APP_TAR=docs-plus-app-$PLATFORM.tar.gz
CLI_TAR=docs-plus-$PLATFORM.tar.gz

[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || { echo "Apple Silicon の Mac で実行してください" >&2; exit 1; }

cargo build --release --locked
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop tauri build --bundles app -- --locked
codesign --verify --deep --strict "$APP"

rm -rf "$OUT"
mkdir -p "$OUT"
# macOS の tar が拡張属性を ._ のファイルとして混ぜないようにする
export COPYFILE_DISABLE=1
tar -czf "$OUT/$APP_TAR" -C "$(dirname "$APP")" docs-plus.app -C "$PWD" LICENSE
tar -czf "$OUT/$CLI_TAR" -C target/release docs-plus -C "$PWD" LICENSE
# OS ごとに分ける。1 つのファイルにすると、ほかの OS の分を載せるときに上書きし合う
(cd "$OUT" && shasum -a 256 "$APP_TAR" "$CLI_TAR" > "SHA256SUMS-$PLATFORM")
ls -lh "$OUT"
