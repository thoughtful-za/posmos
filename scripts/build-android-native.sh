#!/usr/bin/env bash
# Cross-compile libposmos_core.so for Android ABIs. Requires cargo-ndk + Android NDK.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo-ndk >/dev/null 2>&1; then
  echo "Install cargo-ndk: cargo install cargo-ndk" >&2
  exit 1
fi

OUT="$ROOT/sdk/android/posmos-sdk/src/main/jniLibs"
mkdir -p "$OUT"
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -o "$OUT" build -p posmos-core --release
echo "Wrote native libraries under $OUT"
