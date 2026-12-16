#!/bin/sh
# Build (release) and run Rustymatter against the local test server, without the snapshot/driver dev aids.
#   scripts/try.sh [user]      user = alex (default) | bruno | dylan | cleo
set -e
cd "$(dirname "$0")/.."
CARGO_TARGET_DIR=$PWD/.targets/release cargo build --release
TOKEN=$(scripts/dev-server.sh token "${1:-alex}")
exec env RUSTYMATTER_DEV_URL=http://127.0.0.1:8065 RUSTYMATTER_DEV_TOKEN=$TOKEN .targets/release/release/rustymatter
