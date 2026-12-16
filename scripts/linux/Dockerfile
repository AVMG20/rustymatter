# Build + smoke-test image for Rustymatter on Linux (used by scripts/linux-build.sh).
FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      pkg-config clang cmake \
      libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libx11-xcb-dev libxcb1-dev \
      libxcb-xkb-dev libxcb-randr0-dev libxcb-xfixes0-dev libxcb-shape0-dev libxcb-cursor-dev \
      libvulkan-dev libvulkan1 mesa-vulkan-drivers libegl1 libgl1 \
      libfontconfig-dev libfreetype-dev fonts-dejavu-core fonts-noto-color-emoji \
      libasound2-dev libssl-dev libzstd-dev libdbus-1-dev \
      xvfb x11-utils x11-apps imagemagick dbus-x11 curl \
    && rm -rf /var/lib/apt/lists/*
