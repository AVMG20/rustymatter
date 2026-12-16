#!/bin/sh
# Windows cross build from macOS / Linux in Docker with cargo-xwin (downloads the MSVC CRT and
# Windows SDK headers/libs on first use; XWIN_ACCEPT_LICENSE=1 accepts Microsoft's license).
#   scripts/windows-cross.sh [check|build]   default: build (debug)
# Output: the rustymatter-windows-target volume, /target/x86_64-pc-windows-msvc/debug/rustymatter.exe
# Limits: GPUI's D3D11 shaders need fxc.exe (Windows only), so a cross *debug* build embeds
# placeholder shaders (compiles and links, renders nothing) and a cross *release* build fails.
# Real Windows binaries come from a Windows machine or CI (.github/workflows/ci.yml,
# scripts/windows-package.ps1).
set -e
cd "$(dirname "$0")/.."
IMAGE=rustymatter-windows-cross
docker build -q -t $IMAGE scripts/windows >/dev/null
docker run --rm \
  -v "$PWD":/src:ro -w /src \
  -v rustymatter-windows-target:/target -v rustymatter-linux-cargo:/usr/local/cargo/registry \
  -v rustymatter-xwin-cache:/xwin \
  -e CARGO_TARGET_DIR=/target -e XWIN_CACHE_DIR=/xwin -e XWIN_ACCEPT_LICENSE=1 -e CARGO_TERM_COLOR=never \
  $IMAGE cargo xwin "${1:-build}" --locked --target x86_64-pc-windows-msvc
