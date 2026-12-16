#!/bin/sh
# Website screenshots of Rustymatter with the invented "Quillfish Labs" demo team on the LOCAL test server.
#   scripts/shots.sh            reseed the demo (fresh timestamps), build, shoot → site/img/*.png
#   scripts/shots.sh --keep     keep the existing demo posts (only resets unread badges)
# The server shows up as "quillfish.local" (scripts/demo-alias.py), never as 127.0.0.1/localhost.
# Coordinates below are window points for a 1440×900 window; if the layout changes, check each PNG.
set -e
cd "$(dirname "$0")/.."
ROOT=$(pwd)
OUT=site/img
BIN=.targets/bench/release/rustymatter
HOST=quillfish.local
mkdir -p $OUT

CARGO_TARGET_DIR=.targets/bench cargo build --release -q
if [ "$1" = --keep ]; then scripts/demo-seed.sh; else scripts/demo-seed.sh --reset; fi

# Name alias for the server (mDNS name → ::1, forwarded to 127.0.0.1:8065).
ALIAS_PID=
if ! curl -sf -m 3 http://$HOST/api/v4/system/ping >/dev/null 2>&1; then
  python3 -I scripts/demo-alias.py $HOST > /tmp/rm-alias.log 2>&1 &
  ALIAS_PID=$!
  for i in $(seq 1 20); do curl -sf -m 2 http://$HOST/api/v4/system/ping >/dev/null 2>&1 && break; sleep 0.5; done
fi

PIDS=
start() { # name user
  rm -f /tmp/rm-$1.png /tmp/rm-$1.sock
  env RUSTYMATTER_DEV_URL=http://$HOST RUSTYMATTER_DEV_TOKEN="$(scripts/demo-seed.sh token $2)" \
    RUSTYMATTER_DRIVE=/tmp/rm-$1.sock GPUI_SNAPSHOT=/tmp/rm-$1.png RUST_LOG=info "$ROOT/$BIN" > /tmp/rm-$1.log 2>&1 &
  PIDS="$PIDS $!"
  for i in $(seq 1 60); do [ -S /tmp/rm-$1.sock ] && [ -f /tmp/rm-$1.png ] && break; sleep 0.5; done
  scripts/drive.py -s /tmp/rm-$1.sock 'resize 1440 900' 'wait 3000' >/dev/null
}
cleanup() {
  for s in /tmp/rm-shots-mira.sock /tmp/rm-shots-priya.sock; do [ -S $s ] && scripts/drive.py -s $s quit >/dev/null 2>&1 || true; done
  sleep 1; for p in $PIDS $ALIAS_PID; do kill $p 2>/dev/null || true; done
}
trap cleanup EXIT INT TERM

M="scripts/drive.py -s /tmp/rm-shots-mira.sock"
P="scripts/drive.py -s /tmp/rm-shots-priya.sock"
# Settle (the pointer goes somewhere harmless so no hover state shows), then save the frame.
shot() { $M 'move 200 820' 'wait 600' >/dev/null; cp /tmp/rm-shots-mira.png "$OUT/$1.png"; echo "saved $OUT/$1.png"; }
goto() { $M 'key escape' 'wait 200' 'key cmd-k' "type $1" 'wait 700' 'key enter' 'wait 2500' >/dev/null; }

start shots-mira mira
scripts/demo-seed.sh token mira > /tmp/rm-demo-token

# Encrypted DM: Priya's own instance encrypts to Mira's device (both use file-based test keys).
NEED_E2EE=$(python3 -I - <<'EOF'
import json, urllib.request
d = json.load(open("/tmp/rm-demo.json"))
r = urllib.request.Request(f"http://127.0.0.1:8065/api/v4/channels/{d['dms']['priya']}/posts?per_page=20")
tok = open("/tmp/rm-demo-token").read().strip()
r.add_header("Authorization", "Bearer " + tok)
posts = json.load(urllib.request.urlopen(r))["posts"].values()
print("no" if any("swiftymost_encrypted" in (p.get("props") or {}) for p in posts) else "yes")
EOF
)
if [ "$NEED_E2EE" = yes ]; then
  start shots-priya priya
  $P 'key cmd-k' 'type Mira' 'wait 700' 'key enter' 'wait 2500' 'click 900 857' \
     'type Sending this one encrypted: the beta tester list is in the shared drive under Release / 2.4.' 'key enter' 'wait 1500' \
     "type The download codes for the store reviewers are in there too. Please don't paste them in a channel." 'key enter' 'wait 2000' quit >/dev/null || true
fi

# 1. Channel overview: code blocks, collapsed thread, reactions, unread badges.
# The first switch right after start can be dropped while the restored channel loads: go twice.
goto Engineering; goto Engineering; shot channel
# 2. Thread panel ("4 replies" under Oskar's post).
$M 'click 531 343' 'wait 1500' 'scroll 1224 300 3000' 'wait 500' >/dev/null; shot thread
$M 'click 1419 61' 'wait 400' >/dev/null
# 3. Emoji picker from the composer, filtered.
$M 'click 1400 857' 'wait 800' 'type heart' 'wait 600' >/dev/null; shot emoji
$M 'key escape' 'wait 300' >/dev/null
# 4. Search across the server.
$M 'key cmd-shift-f' 'wait 500' 'type tide' 'key enter' 'wait 2500' >/dev/null; shot search
$M 'click 1419 61' 'wait 400' >/dev/null
# 5. Releases: pinned checklist, animated GIF, a mention of me.
goto Releases; shot releases
# 6. Encrypted DM with the key comparison dialog.
goto Priya
if [ "$NEED_E2EE" = yes ]; then
  $M 'click 900 857' "type Got it, thanks. I'll add the two people from support to the list." 'key enter' 'wait 2000' >/dev/null
fi
$M 'click 1286 61' 'wait 1000' >/dev/null; shot e2ee
$M 'key escape' 'wait 300' >/dev/null
# 7. Settings ▸ Encryption.
$M 'key cmd-,' 'wait 1200' 'click 50 232' 'wait 1000' >/dev/null; shot settings
$M 'key escape' >/dev/null || true

# WebP copies for the page (the PNGs stay as the full-size originals).
if command -v cwebp >/dev/null; then
  for f in $OUT/*.png; do [ "$f" = $OUT/icon.png ] && continue; cwebp -quiet -q 82 "$f" -o "${f%.png}.webp"; done
fi
grep -E "ERROR|panicked" /tmp/rm-shots-mira.log | tail -5 || true
echo "done: $(ls $OUT/*.png | wc -l | tr -d ' ') screenshots in $OUT. Look at each one before publishing."
