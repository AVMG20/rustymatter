#!/bin/sh
# Local Mattermost test server (Docker) with seeded users/teams/channels. Test-only credentials.
#   scripts/dev-server.sh          start (if needed) + seed (idempotent)
#   scripts/dev-server.sh token U  print a fresh session token for user U (alex|bruno|dylan|cleo), password is "Rustymatter-1"
#   scripts/dev-server.sh stop | reset
set -e
NAME=rustymatter-mm; URL=http://127.0.0.1:8065
case "$1" in
  stop) docker stop $NAME; exit;;
  reset) docker rm -f $NAME; exit;;
  token) curl -si -m 10 -d "{\"login_id\":\"$2\",\"password\":\"Rustymatter-1\"}" $URL/api/v4/users/login | awk 'tolower($1)=="token:"{print $2}' | tr -d '\r'; exit;;
esac
docker inspect $NAME >/dev/null 2>&1 || docker run -d --name $NAME -p 127.0.0.1:8065:8065 --platform linux/amd64 mattermost/mattermost-preview:latest >/dev/null
docker start $NAME >/dev/null
until curl -sf -m 3 $URL/api/v4/system/ping >/dev/null; do sleep 3; done
python3 -I "$(dirname "$0")/dev-seed.py" $URL
