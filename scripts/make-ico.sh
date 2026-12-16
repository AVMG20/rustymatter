#!/bin/sh
# Builds assets/icon/AppIcon.ico (16–256 px, PNG entries) from assets/icon/AppIcon.png on macOS.
# build.rs embeds it in Windows builds as icon resource 1, which GPUI uses for the window and
# taskbar icon.
set -e
cd "$(dirname "$0")/.."
D=$(mktemp -d)
for s in 16 24 32 48 64 128 256; do
  sips -z $s $s assets/icon/AppIcon.png --out "$D/$s.png" >/dev/null
done
python3 -I - "$D" assets/icon/AppIcon.ico <<'EOF'
import struct, sys
src, out = sys.argv[1], sys.argv[2]
sizes = [16, 24, 32, 48, 64, 128, 256]
images = [open(f"{src}/{s}.png", "rb").read() for s in sizes]
header = struct.pack("<HHH", 0, 1, len(sizes))
offset = 6 + 16 * len(sizes)
entries = b""
for s, data in zip(sizes, images):
    entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
with open(out, "wb") as f:
    f.write(header + entries + b"".join(images))
EOF
