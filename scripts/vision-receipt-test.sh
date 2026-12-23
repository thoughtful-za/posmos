#!/usr/bin/env bash
# Real Vision OCR on macOS, shipped row rebuild, then HudEngine. Synthetic receipt only.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

EXPECTED='locked=true time=2026-12-18T23:32:10 terminal=12345678 uti=11b5b3d2-7c4f-4aed-9461-95b14c5dac36 rrn=04AbCd001005 auth=123456 response=00 amount=30000'

# Compare the whole line. A substring check can pass a wrong UTI when the time matches.
line_is_exact() {
  local parsed="$1"
  if [[ "$parsed" == "$EXPECTED" ]]; then
    return 0
  fi
  return 1
}

self_test() {
  local wrong_uti='locked=true time=2026-12-18T23:32:10 terminal=12345678 uti=SupervisorId rrn=04AbCd001005 auth=123456 response=00 amount=30000'
  local wrong_rrn='locked=true time=2026-12-18T23:32:10 terminal=12345678 uti=11b5b3d2-7c4f-4aed-9461-95b14c5dac36 rrn=95b14c5dac36 auth=123456 response=00 amount=30000'
  if line_is_exact "$wrong_uti"; then
    echo "self-test failed: wrong uti was accepted" >&2
    exit 1
  fi
  if line_is_exact "$wrong_rrn"; then
    echo "self-test failed: wrong rrn was accepted" >&2
    exit 1
  fi
  if ! line_is_exact "$EXPECTED"; then
    echo "self-test failed: the exact line was rejected" >&2
    exit 1
  fi
  echo "self-test passed"
}

self_test

swiftc -O -parse-as-library scripts/vision-receipt-test.swift sdk/ios/Sources/PosmosSDK/OcrRows.swift -o /tmp/vision-receipt-test -framework AppKit -framework Vision -framework CoreImage
cargo build -p posmos-core --bin hud-frames >/dev/null

run_hud() {
  local text="$1"
  printf '%s' "$text" | cargo run -q -p posmos-core --bin hud-frames
}

failed=0
ocr_dir="$(mktemp -d)"

record_failure() {
  local variant="$1"
  failed=1
  echo "OCR TEXT for $variant:"
  cat "$ocr_dir/$variant"
}

for variant in clean-90 clean-70 rotated contrast monitor blur-90; do
  /tmp/vision-receipt-test "$variant" > "$ocr_dir/$variant"
  parsed="$(run_hud "$(cat "$ocr_dir/$variant")")"
  echo "$variant $parsed"
  if ! line_is_exact "$parsed"; then
    record_failure "$variant"
  fi
done

for variant in blur clean-50 blur-50; do
  /tmp/vision-receipt-test "$variant" > "$ocr_dir/$variant"
  parsed="$(run_hud "$(cat "$ocr_dir/$variant")")"
  echo "$variant $parsed"
  if [[ "$parsed" == locked=true* ]]; then
    if ! line_is_exact "$parsed"; then
      record_failure "$variant"
    fi
  elif [[ "$parsed" == locked=false* ]]; then
    echo "$variant did not lock"
  else
    echo "unexpected output for $variant: $parsed" >&2
    failed=1
  fi
done

focus_parsed="$(
  {
    cat "$ocr_dir/blur"
    printf '\n---POSMOS-FRAME---\n'
    cat "$ocr_dir/clean-70"
  } | cargo run -q -p posmos-core --bin hud-frames -- --focus
)"
echo "focus-sequence $focus_parsed"
if ! line_is_exact "$focus_parsed"; then
  failed=1
  echo "OCR TEXT for focus blur:"
  cat "$ocr_dir/blur"
  echo "OCR TEXT for focus clean-70:"
  cat "$ocr_dir/clean-70"
fi

if [[ "$failed" -ne 0 ]]; then
  exit 1
fi
