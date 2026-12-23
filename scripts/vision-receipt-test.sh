#!/usr/bin/env bash
# Real Vision OCR on macOS, then the core parser. Synthetic receipt only.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
swiftc -O -parse-as-library scripts/vision-receipt-test.swift sdk/ios/Sources/PosmosSDK/OcrRows.swift -o /tmp/vision-receipt-test -framework AppKit -framework Vision
cargo build -p posmos-core --bin parse-receipt >/dev/null
for variant in clean rotated blur contrast monitor; do
  text="$(/tmp/vision-receipt-test "$variant")"
  parsed="$(printf '%s' "$text" | cargo run -q -p posmos-core --bin parse-receipt)"
  echo "$variant $parsed"
  echo "$parsed" | grep -q 'uti=11b5b3d2-7c4f-4aed-9461-95b14c5dac36'
  echo "$parsed" | grep -q 'rrn=04AbCd001005'
  echo "$parsed" | grep -q 'terminal=12345678'
  echo "$parsed" | grep -q 'auth=123456'
  echo "$parsed" | grep -q 'response=00'
  echo "$parsed" | grep -q 'amount=30000'
  echo "$parsed" | grep -q 'time=2026-12-18T23:32:10'
done
