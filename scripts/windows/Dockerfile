# Cross-compiles Rustymatter for x86_64-pc-windows-msvc with cargo-xwin (scripts/windows-cross.sh).
FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends clang lld llvm \
    && rm -rf /var/lib/apt/lists/*
RUN rustup target add x86_64-pc-windows-msvc && cargo install --locked cargo-xwin
