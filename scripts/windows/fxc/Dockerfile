# Runs Microsoft's fxc.exe (Windows SDK) under Wine to compile GPUI's D3D11 shaders for a
# Windows release build cross-compiled on macOS / Linux (scripts/windows-release.sh).
FROM --platform=linux/amd64 debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends wine64 \
    && rm -rf /var/lib/apt/lists/*
