#!/bin/sh
# Use prebuilt, platform-compatible binaries. Never package an operator key.
set -eu
cd "$(dirname "$0")/../.."
bin=${1:-target/release}
out=${2:-target/qubit-testnet-1-linux-x86_64.tar.gz}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
install -m755 "$bin/qubit-node" "$bin/qubit-release" "$tmp/"
install -m644 deploy/update/setup.sh deploy/update/updater.py deploy/update/qubit-update.* deploy/update/README.md "$tmp/"
install -m644 crates/qubit-core/src/state/v[45678].manifest "$tmp/"
tar -czf "$out" -C "$tmp" qubit-node qubit-release updater.py setup.sh README.md qubit-update.service qubit-update.timer v4.manifest v5.manifest v6.manifest v7.manifest v8.manifest
sha256sum "$out"
