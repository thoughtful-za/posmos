#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

cargo build -p posmos-core --release
LIB="$ROOT/target/release/libposmos_core.so"
if [[ ! -f "$LIB" ]]; then
  LIB="$ROOT/target/release/libposmos_core.dylib"
fi

SWIFT_OUT="$ROOT/sdk/ios/Sources/PosmosSDK/Generated"
FFI_OUT="$ROOT/sdk/ios/Sources/PosmosCoreFFI/include"
KOTLIN_OUT="$ROOT/sdk/android/posmos-sdk/src/main/kotlin"

mkdir -p "$SWIFT_OUT" "$FFI_OUT" "$KOTLIN_OUT"
cargo run -p posmos-core --bin uniffi-bindgen -- generate --library "$LIB" --language swift --out-dir /tmp/posmos-uniffi-swift --no-format
cargo run -p posmos-core --bin uniffi-bindgen -- generate --library "$LIB" --language kotlin --out-dir /tmp/posmos-uniffi-kotlin --no-format

cp /tmp/posmos-uniffi-swift/posmos_core.swift "$SWIFT_OUT/posmos_core.swift"
cp /tmp/posmos-uniffi-swift/posmos_coreFFI.h "$FFI_OUT/posmos_coreFFI.h"
cp /tmp/posmos-uniffi-swift/posmos_coreFFI.modulemap "$FFI_OUT/module.modulemap"
mkdir -p "$KOTLIN_OUT/uniffi/posmos_core"
cp /tmp/posmos-uniffi-kotlin/uniffi/posmos_core/posmos_core.kt "$KOTLIN_OUT/uniffi/posmos_core/posmos_core.kt"
echo "Generated UniFFI bindings for Swift and Kotlin."
