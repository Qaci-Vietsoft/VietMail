#!/usr/bin/env bash
# Zips the Linux release build as dist/vietmail-<version>-linux-x64.zip: the desktop app with the CLI
# and the MCP gateway beside it, as in the Windows package.
# Usage, on Linux x64:
#   cargo build --release --locked -p vietmail-ui-egui -p vietmail-cli -p vietmail-mcp
#   scripts/package-linux.sh
#
# The programs need the glibc of the system they are built on, or a newer one: release.yml builds
# on Ubuntu 22.04 (glibc 2.35).
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
target="${CARGO_TARGET_DIR:-target}/release"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
for name in vietmail-desktop vietmail-cli vietmail-mcp; do
    install -m 755 "$target/$name" "$stage/$name"
    strip "$stage/$name"
done
install -m 644 crates/ui-egui/assets/vietmail.png crates/ui-egui/assets/fonts/OFL-be-vietnam-pro.txt THIRD-PARTY-NOTICES.md "$stage/"
mkdir -p dist
zip="$PWD/dist/vietmail-$version-linux-x64.zip"
rm -f "$zip"
# zipfile keeps the permission to run.
(cd "$stage" && python3 -m zipfile -c "$zip" *)
(cd dist && sha256sum "vietmail-$version-linux-x64.zip" | tee SHA256SUMS-linux.txt)
