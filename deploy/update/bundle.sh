#!/bin/sh
# Use prebuilt, platform-compatible binaries. Never package an operator key.
set -eu
cd "$(dirname "$0")/../.."
bin=${1:-target/release}
out=${2:-target/qubit-testnet-1-linux-x86_64.tar.gz}
version=$(python3 -c 'import json; print(json.load(open("deploy/update/release.json"))["software_version"])')
[ "$("$bin/qubit-node" --version)" = "qubit-node $version" ] || exit 1
for exe in "$bin/qubit-node" "$bin/qubit-release"; do
    symbols=$(readelf -V "$exe")
    highest=$(printf "%s\n" "$symbols" | grep -oE "GLIBC_[0-9.]+" | sort -V | tail -1)
    echo "$exe requires $highest"
    [ -n "$highest" ] && dpkg --compare-versions "${highest#GLIBC_}" le 2.34 || exit 1
done
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
install -m755 "$bin/qubit-node" "$bin/qubit-release" "$tmp/"
install -m644 deploy/update/setup.sh deploy/update/release.json deploy/update/release.sha256 deploy/update/updater.py deploy/update/qubit-update.* deploy/update/README.md "$tmp/"
install -m644 crates/qubit-core/src/state/v[45678].manifest "$tmp/"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -czf "$out" -C "$tmp" qubit-node qubit-release updater.py setup.sh release.json release.sha256 README.md qubit-update.service qubit-update.timer v4.manifest v5.manifest v6.manifest v7.manifest v8.manifest
sha256sum "$out"
(cd "$(dirname "$out")" && sha256sum "$(basename "$out")" > SHA256SUMS)
