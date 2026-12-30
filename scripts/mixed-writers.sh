#!/usr/bin/env bash
# Run from the candidate repository with a separate clean base checkout.
set -euo pipefail
base=$(realpath "${1:?provide a base checkout}")
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
# Copy only the source so the base checkout stays untouched.
mkdir "$scratch/base"
git -C "$base" archive HEAD | tar -x -C "$scratch/base"
cp crates/qubit-storage/examples/mixed_writers.rs "$scratch/base/crates/qubit-storage/examples/"
export CARGO_TARGET_DIR="$scratch/target"
build=(cargo build --release --locked -p qubit-storage --example mixed_writers)
"${build[@]}" --manifest-path "$scratch/base/Cargo.toml"
cp "$CARGO_TARGET_DIR/release/examples/mixed_writers" "$scratch/base-writer"
"${build[@]}" --features shadow-accounts
cd "$scratch"
for height in 1 2 3 4 5 6; do
  case "$height" in
    1|4) ./base-writer "$height" ;;
    *) "$CARGO_TARGET_DIR/release/examples/mixed_writers" "$height" ;;
  esac
done
