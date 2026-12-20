#!/usr/bin/env bash
# Build posmos-core for iOS device + simulator and wrap an XCFramework.
# Requires macOS + Xcode.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
cargo build -p posmos-core --release --target aarch64-apple-ios
cargo build -p posmos-core --release --target aarch64-apple-ios-sim

OUT="$ROOT/sdk/ios/Frameworks"
rm -rf "$OUT"
mkdir -p "$OUT/headers"
cp sdk/ios/Sources/PosmosCoreFFI/include/posmos_coreFFI.h "$OUT/headers/"
cp sdk/ios/Sources/PosmosCoreFFI/include/module.modulemap "$OUT/headers/"

xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/libposmos_core.a -headers "$OUT/headers" \
  -library target/aarch64-apple-ios-sim/release/libposmos_core.a -headers "$OUT/headers" \
  -output "$OUT/PosmosCore.xcframework"

echo "Wrote $OUT/PosmosCore.xcframework"
