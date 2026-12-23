#!/usr/bin/env bash
# Real Vision OCR on macOS, shipped row rebuild, then HudEngine. Synthetic receipt only.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
swiftc -O -parse-as-library scripts/vision-receipt-test.swift sdk/ios/Sources/PosmosSDK/OcrRows.swift -o /tmp/vision-receipt-test -framework AppKit -framework Vision -framework CoreImage
cargo build -p posmos-core --bin hud-frames >/dev/null

expect_exact() {
  local variant="$1"
  local text="$2"
  local parsed
  parsed="$(printf '%s' "$text" | cargo run -q -p posmos-core --bin hud-frames)"
  echo "$variant $parsed"
  echo "$parsed" | grep -q 'locked=true'
  echo "$parsed" | grep -q 'uti=11b5b3d2-7c4f-4aed-9461-95b14c5dac36'
  echo "$parsed" | grep -q 'rrn=04AbCd001005'
  echo "$parsed" | grep -q 'terminal=12345678'
  echo "$parsed" | grep -q 'auth=123456'
  echo "$parsed" | grep -q 'response=00'
  echo "$parsed" | grep -q 'amount=30000'
  echo "$parsed" | grep -q 'time=2026-12-18T23:32:10'
}

expect_exact_or_unlocked() {
  local variant="$1"
  local text="$2"
  local parsed
  parsed="$(printf '%s' "$text" | cargo run -q -p posmos-core --bin hud-frames)"
  echo "$variant $parsed"
  if echo "$parsed" | grep -q 'locked=true'; then
    echo "$parsed" | grep -q 'uti=11b5b3d2-7c4f-4aed-9461-95b14c5dac36'
    echo "$parsed" | grep -q 'rrn=04AbCd001005'
    echo "$parsed" | grep -q 'terminal=12345678'
    echo "$parsed" | grep -q 'auth=123456'
    echo "$parsed" | grep -q 'response=00'
    echo "$parsed" | grep -q 'amount=30000'
    echo "$parsed" | grep -q 'time=2026-12-18T23:32:10'
  else
    echo "$variant did not lock"
  fi
}

for variant in clean-90 clean-70 rotated contrast monitor blur; do
  text="$(/tmp/vision-receipt-test "$variant")"
  if ! expect_exact "$variant" "$text"; then
    echo "OCR TEXT for $variant:"
    printf '%s\n' "$text"
    exit 1
  fi
done

for variant in clean-50 blur-50; do
  text="$(/tmp/vision-receipt-test "$variant")"
  if ! expect_exact_or_unlocked "$variant" "$text"; then
    echo "OCR TEXT for $variant:"
    printf '%s\n' "$text"
    exit 1
  fi
done
