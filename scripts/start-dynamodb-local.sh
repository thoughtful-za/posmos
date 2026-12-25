#!/usr/bin/env bash
set -euo pipefail
ROOT="${DYNAMODB_LOCAL_DIR:-/tmp/dynamodb-local}"
VERSION="2026-10-14"
SHA="7a94eb65f81aee270738751a4e5e3e6a7ad02a5d25194f55b83e08ec2ba6342b"
mkdir -p "$ROOT"
cd "$ROOT"
if [[ ! -f DynamoDBLocal.jar ]]; then
  curl -fsSL -o "dynamodb_local_${VERSION}.tar.gz" \
    "https://d1ni2b6xgvw0s0.cloudfront.net/v2.x/dynamodb_local_${VERSION}.tar.gz"
  echo "${SHA}  dynamodb_local_${VERSION}.tar.gz" | sha256sum -c -
  tar -xzf "dynamodb_local_${VERSION}.tar.gz"
fi
exec java -Djava.library.path=./DynamoDBLocal_lib -jar DynamoDBLocal.jar -sharedDb -port 8000
