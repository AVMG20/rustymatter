#!/bin/sh
# Reproducible Linux build, tests, package and smoke test of Rustymatter in Docker.
#   scripts/linux-build.sh build      debug build            → binary in the docker volume
#   scripts/linux-build.sh release    release build + tarball → dist/rustymatter-<version>-linux-<arch>.tar.gz
#   scripts/linux-build.sh test       cargo test (app + workspace crates) on Linux
#   scripts/linux-build.sh run [user] [shot.png]
#        runs the debug binary under Xvfb + Mesa llvmpipe (software GL) against the local test
#        server (scripts/dev-server.sh, reached as host.docker.internal:8065), waits for it to
#        load and writes a screenshot (default /tmp/rustymatter-linux.png). Log: <shot>.log
#   scripts/linux-build.sh all        build + test + run
# Uses its own volumes (rustymatter-linux-target, rustymatter-linux-cargo); never touches .targets/.
# Arch follows the Docker host (arm64 on Apple silicon); set PLATFORM=linux/amd64 for x86_64
# (slow under emulation).
set -e
cd "$(dirname "$0")/.."
IMAGE=rustymatter-linux-build
PLATFORM=${PLATFORM:-}
PLAT_ARG=${PLATFORM:+--platform $PLATFORM}
VOL_TARGET=rustymatter-linux-target${PLATFORM:+-$(echo "$PLATFORM" | tr / -)}
VOL_CARGO=rustymatter-linux-cargo

image() {
  docker build -q $PLAT_ARG -t $IMAGE scripts/linux >/dev/null
}

in_docker() {
  docker run --rm $PLAT_ARG \
    -v "$PWD":/src:ro -w /src \
    -v $VOL_TARGET:/target -v $VOL_CARGO:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/target -e CARGO_TERM_COLOR=never \
    --add-host host.docker.internal:host-gateway \
    "$@"
}

build() {
  image
  in_docker $IMAGE cargo build --locked "$@"
}

case "${1:-all}" in
  build) build ;;
  release)
    build --release
    VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
    mkdir -p dist
    in_docker -v "$PWD/dist":/dist $IMAGE sh -ec '
      ARCH=$(uname -m); D=/tmp/rustymatter-'"$VERSION"'
      mkdir -p $D/share/applications $D/share/icons/hicolor/512x512/apps
      cp /target/release/rustymatter $D/rustymatter
      cp assets/icon/AppIcon.png $D/share/icons/hicolor/512x512/apps/rustymatter.png
      cp packaging/linux/rustymatter.desktop $D/share/applications/
      cp packaging/linux/README.txt $D/
      tar -C /tmp -czf /dist/rustymatter-'"$VERSION"'-linux-$ARCH.tar.gz rustymatter-'"$VERSION"'
      echo "dist/rustymatter-'"$VERSION"'-linux-$ARCH.tar.gz"'
    ;;
  test)
    image
    in_docker $IMAGE sh -ec 'cargo test --locked --bin rustymatter
      cargo test --locked -p rustymatter-crypto -p rustymatter-markdown -p mm-api -p rustymatter-store'
    ;;
  run)
    U=${2:-alex}; SHOT=${3:-/tmp/rustymatter-linux.png}
    TOKEN=$(scripts/dev-server.sh token "$U")
    [ -n "$TOKEN" ] || { echo "no token for $U (is the dev server up? scripts/dev-server.sh)"; exit 1; }
    image
    OUT=$(dirname "$SHOT"); NAME=$(basename "$SHOT")
    in_docker -v "$OUT":/out -e RUSTYMATTER_DEV_TOKEN="$TOKEN" -e SHOT="$NAME" -e WAIT="${WAIT:-25}" -e VK="${VK:-}" $IMAGE sh -c '
      # Mesa software rendering. Lavapipe (Vulkan) renders but presents a black 32-bit window
      # under Xvfb, so hide the Vulkan drivers and let wgpu use llvmpipe over OpenGL (the loader
      # logs "Found no drivers" once). VK=1 tries lavapipe anyway.
      if [ "$VK" = 1 ]; then export VK_ICD_FILENAMES=$(ls /usr/share/vulkan/icd.d/lvp_icd.*.json | head -1)
      else export VK_ICD_FILENAMES=/nonexistent.json; fi
      export DISPLAY=:99 XDG_RUNTIME_DIR=/tmp/xdg HOME=/tmp/home
      mkdir -p $XDG_RUNTIME_DIR $HOME && chmod 700 $XDG_RUNTIME_DIR
      Xvfb :99 -screen 0 1600x1000x24 -nolisten tcp >/dev/null 2>&1 &
      sleep 1
      eval $(dbus-launch --sh-syntax)
      RUSTYMATTER_DEV_URL=http://host.docker.internal:8065 RUST_LOG=info \
        /target/debug/rustymatter > /out/$SHOT.log 2>&1 &
      PID=$!
      sleep ${WAIT:-25}
      if kill -0 $PID 2>/dev/null; then echo "app running"; else echo "app exited:"; tail -30 /out/$SHOT.log; fi
      xwd -root -silent -display :99 | convert xwd:- png:/out/$SHOT
      kill $PID 2>/dev/null; wait $PID 2>/dev/null
      echo "screenshot /out/$SHOT"'
    echo "screenshot $SHOT, log $SHOT.log"
    ;;
  all)
    "$0" build && "$0" test && "$0" run
    ;;
  *) sed -n '2,15p' "$0"; exit 1 ;;
esac
