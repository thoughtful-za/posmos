#!/usr/bin/env bash
# Build provided.al2023 arm64 Lambda bootstraps. Requires the aarch64 target
# and a linker (cargo-lambda or a cross toolchain).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TARGET="${POSMOS_LAMBDA_TARGET:-aarch64-unknown-linux-gnu}"
rustup target add "$TARGET"

cargo build --release --target "$TARGET" -p posmos-api -p posmos-callback-worker --bins

mkdir -p dist/posmos-api dist/posmos-callback-worker dist/posmos-maintenance
cp "target/$TARGET/release/posmos-api" dist/posmos-api/bootstrap
cp "target/$TARGET/release/posmos-callback-worker" dist/posmos-callback-worker/bootstrap
cp "target/$TARGET/release/posmos-maintenance" dist/posmos-maintenance/bootstrap
(cd dist/posmos-api && zip -q ../posmos-api.zip bootstrap)
(cd dist/posmos-callback-worker && zip -q ../posmos-callback-worker.zip bootstrap)
(cd dist/posmos-maintenance && zip -q ../posmos-maintenance.zip bootstrap)
echo "Wrote dist/posmos-api.zip, dist/posmos-callback-worker.zip and dist/posmos-maintenance.zip"
