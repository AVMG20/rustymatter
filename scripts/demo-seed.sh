#!/bin/sh
# Demo team "Quillfish Labs" with invented people on the LOCAL test server, for screenshots.
#   scripts/demo-seed.sh            seed (idempotent; also resets avatars, statuses and unread badges)
#   scripts/demo-seed.sh --reset    delete the demo posts and seed again with fresh timestamps
#   scripts/demo-seed.sh token [U]  print a session token for a demo user (default mira)
# Users: mira tomas priya oskar hana felix juno, password "Quillfish-demo-1" (local throwaway).
set -e
cd "$(dirname "$0")/.."
URL=http://127.0.0.1:8065
if [ "$1" = token ]; then
  curl -si -m 10 -d "{\"login_id\":\"${2:-mira}\",\"password\":\"Quillfish-demo-1\"}" $URL/api/v4/users/login | awk 'tolower($1)=="token:"{print $2}' | tr -d '\r'
  exit
fi
scripts/dev-server.sh >/dev/null          # server up + base test users (the admin)
ADMIN=$(scripts/dev-server.sh token alex)
ASSETS=/tmp/rm-demo-assets
swift scripts/demo-assets.swift $ASSETS mira:MC:7a5af5 tomas:TR:2f9e8f priya:PN:d0743c oskar:OL:3b7dd8 \
  hana:HM:c2447a felix:FA:5d8a3a juno:JA:a06a2c >/dev/null
python3 -I scripts/demo-seed.py $URL "$ADMIN" $ASSETS "$@"
