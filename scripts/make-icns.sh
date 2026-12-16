#!/bin/sh
# Builds assets/icon/AppIcon.icns from assets/icon/AppIcon.png (1024 px).
set -e
cd "$(dirname "$0")/.."
D=$(mktemp -d)/AppIcon.iconset; mkdir -p "$D"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon/AppIcon.png --out "$D/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2)); sips -z $d $d assets/icon/AppIcon.png --out "$D/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$D" -o assets/icon/AppIcon.icns
