#!/bin/sh
# Windows x86_64 release zip cross-compiled on macOS:
#   scripts/windows-release.sh   → dist/rustymatter-<version>-windows-x86_64.zip
#
# Needs: rustup target x86_64-pc-windows-msvc, cargo-xwin (`cargo install --locked cargo-xwin`;
# it downloads the MSVC CRT + Windows SDK libraries and accepts Microsoft's license through
# XWIN_ACCEPT_LICENSE=1), Homebrew llvm + lld (clang-cl, lld-link, llvm-rc), msitools, zip, and
# Docker with linux/amd64 emulation (Rosetta).
#
# GPUI's D3D11 shaders must be compiled by fxc.exe, which only exists for Windows. This script
# takes fxc.exe and d3dcompiler_47.dll from the Windows SDK installer on Microsoft's Visual Studio
# CDN, runs them under Wine in an amd64 Docker container, and hands the .cso files to the build
# through GPUI_SHADERS_DIR. Everything is cached under .targets/ (win-tools, win-shaders, win).
# The same zip comes from a Windows machine or CI via scripts/windows-package.ps1.
set -e
cd "$(dirname "$0")/.."
ROOT=$PWD
TARGET=x86_64-pc-windows-msvc
TOOLS=$ROOT/.targets/win-tools
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/.targets/win}
export XWIN_ACCEPT_LICENSE=1
export PATH=/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
HLSL=$(cargo metadata --locked --format-version 1 --filter-platform $TARGET | python3 -I -c '
import json, sys, os
m = json.load(sys.stdin)
p = next(p for p in m["packages"] if p["name"] == "gpui_renderer_d3d11")
print(os.path.join(os.path.dirname(p["manifest_path"]), "src", "shaders.hlsl"))')
SHADER_VERSION=$(shasum -a 256 "$HLSL" | cut -c1-16)
SHADERS=$ROOT/.targets/win-shaders/$SHADER_VERSION

# 1. fxc.exe + d3dcompiler_47.dll from the Windows SDK ("Windows SDK for Windows Store Apps Tools" MSI).
if [ ! -f "$TOOLS/fxc/fxc.exe" ] || [ ! -f "$TOOLS/fxc/d3dcompiler_47.dll" ]; then
  echo "Fetching fxc.exe from the Windows SDK…"
  rm -rf "$TOOLS/sdk" && mkdir -p "$TOOLS/sdk" "$TOOLS/fxc"
  python3 -I - "$TOOLS/sdk" <<'EOF'
import json, os, subprocess, sys, urllib.request
out = sys.argv[1]
MSI = "Windows SDK for Windows Store Apps Tools-x86_en-us.msi"
def get(url):
    with urllib.request.urlopen(url) as r:
        return r.read()
channel = json.loads(get("https://aka.ms/vs/17/release/channel"))
url = next(i for i in channel["channelItems"] if i["id"] == "Microsoft.VisualStudio.Manifests.VisualStudio")["payloads"][0]["url"]
manifest = json.loads(get(url))
sdks = sorted((p for p in manifest["packages"] if p["id"].startswith("Win11SDK_")), key=lambda p: p["id"])
def name(pl):
    return pl["fileName"].replace("\\", "/").split("/")[-1]
sdk = next(p for p in reversed(sdks) if any(name(pl) == MSI for pl in p.get("payloads", [])))
payloads = {name(pl): pl["url"] for pl in sdk["payloads"]}
msi = os.path.join(out, "tools.msi")
open(msi, "wb").write(get(payloads[MSI]))
media = subprocess.run(["msiinfo", "export", msi, "Media"], check=True, capture_output=True, text=True).stdout
for line in media.splitlines()[3:]:
    cols = line.split("\t")
    if len(cols) > 3 and cols[3].endswith(".cab"):
        open(os.path.join(out, cols[3]), "wb").write(get(payloads[cols[3]]))
print(sdk["id"])
EOF
  (cd "$TOOLS/sdk" && msiextract -C x tools.msi >/dev/null)
  cp "$(find "$TOOLS/sdk/x" -path '*/bin/*/x64/fxc.exe' | sort | tail -1)" "$TOOLS/fxc/fxc.exe"
  cp "$(find "$TOOLS/sdk/x" -path '*/bin/*/x64/d3dcompiler_47.dll' | sort | tail -1)" "$TOOLS/fxc/d3dcompiler_47.dll"
  rm -rf "$TOOLS/sdk"
fi

# 2. Shaders: the same fxc invocation as gpui_renderer_d3d11's build.rs on Windows (release: /O3).
MODULES="quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite"
if [ "$(ls "$SHADERS"/*.cso 2>/dev/null | wc -l | tr -d ' ')" != 16 ]; then
  echo "Compiling D3D11 shaders with fxc.exe under Wine…"
  docker build -q --platform linux/amd64 -t rustymatter-fxc-wine scripts/windows/fxc >/dev/null
  W=$(mktemp -d) && mkdir -p "$W/cso"
  cp "$TOOLS/fxc/fxc.exe" "$TOOLS/fxc/d3dcompiler_47.dll" "$W/" && cp "$HLSL" "$W/shaders.hlsl"
  docker run --rm --platform linux/amd64 -v "$W":/w -w /w \
    -e WINEDEBUG=-all -e WINEDLLOVERRIDES=d3dcompiler_47=n -e WINEPREFIX=/tmp/wineprefix \
    rustymatter-fxc-wine sh -c "
      /usr/lib/wine/wine64 wineboot -i >/dev/null 2>&1 || true
      for m in $MODULES; do
        for st in vertex:vs fragment:ps; do
          e=\${st%%:*} s=\${st##*:}
          /usr/lib/wine/wine64 fxc.exe /nologo /T \${s}_4_1 /E \${m}_\$e /Fo cso/\${m}_\$s.cso /O3 shaders.hlsl >/dev/null || exit 1
        done
      done"
  [ "$(ls "$W"/cso/*.cso | wc -l | tr -d ' ')" = 16 ] || { echo "fxc did not produce all 16 shaders" >&2; exit 1; }
  mkdir -p "$SHADERS" && cp "$W"/cso/*.cso "$SHADERS/" && rm -rf "$W"
fi
export GPUI_SHADERS_DIR=$SHADERS

# 3. Build (static CRT via .cargo/config.toml, icon + version info via build.rs). Source paths in
# panic messages are remapped so the exe carries no local home directory.
CARGO_HOME_DIR=${CARGO_HOME:-$HOME/.cargo}
# The same for C dependencies' __FILE__ (cargo-xwin adds CL_FLAGS to the target's clang-cl only).
export CL_FLAGS="/clang:-ffile-prefix-map=$CARGO_HOME_DIR=/cargo /clang:-ffile-prefix-map=$ROOT=/rustymatter /clang:-ffile-prefix-map=$HOME=/home"
cargo xwin build --locked --release --target $TARGET --config "target.$TARGET.rustflags=[
  '--remap-path-prefix=$CARGO_HOME_DIR=/cargo', '--remap-path-prefix=$ROOT=/rustymatter',
  '--remap-path-prefix=$HOME=/home']"
if LC_ALL=C grep -q "$HOME" "$CARGO_TARGET_DIR/$TARGET/release/rustymatter.exe"; then
  echo "warning: rustymatter.exe still contains $HOME" >&2
fi

# 4. Zip: one folder with Rustymatter.exe and README.txt (like scripts/windows-package.ps1).
STAGE=$(mktemp -d)
mkdir "$STAGE/rustymatter-$VERSION"
cp "$CARGO_TARGET_DIR/$TARGET/release/rustymatter.exe" "$STAGE/rustymatter-$VERSION/Rustymatter.exe"
cp packaging/windows/README.txt "$STAGE/rustymatter-$VERSION/README.txt"
mkdir -p dist
ZIP=$ROOT/dist/rustymatter-$VERSION-windows-x86_64.zip
rm -f "$ZIP"
(cd "$STAGE" && zip -q -X -r "$ZIP" "rustymatter-$VERSION")
rm -rf "$STAGE"
echo "dist/rustymatter-$VERSION-windows-x86_64.zip"
