#!/usr/bin/env bash
# Smoke-test a built image: it starts, passes its own healthcheck, accepts the
# generated admin password, and can store and serve a file. /srv and /data are
# the image's own anonymous volumes, removed again with the container.
#
# Usage: scripts/docker-smoke-test.sh IMAGE
set -euo pipefail

image=${1:?usage: $0 IMAGE}
name="fb-smoke-$$"

cleanup() {
  status=$?
  if [ "$status" -ne 0 ]; then
    echo "--- container logs ---" >&2
    docker logs "$name" >&2 2>&1 || true
  fi
  docker rm -f -v "$name" >/dev/null 2>&1 || true
  exit "$status"
}
trap cleanup EXIT

step() { echo "==> $*"; }

step "starting $image"
docker run -d --name "$name" -p 127.0.0.1::8080 "$image" >/dev/null
port=$(docker port "$name" 8080/tcp | head -n1 | sed 's/.*://')
base="http://127.0.0.1:$port"

step "waiting for $base/api/health"
for _ in $(seq 1 30); do
  curl -fsS "$base/api/health" >/dev/null 2>&1 && break
  sleep 1
done
[ "$(curl -fsS "$base/api/health")" = ok ]

step "running the image's healthcheck command"
docker exec "$name" /usr/local/bin/filebrowser healthcheck

step "logging in with the generated admin password"
password=$(docker logs "$name" 2>&1 | sed -n 's/.*with password: \([A-Za-z0-9]*\).*/\1/p' | head -n1)
[ -n "$password" ] || { echo "no admin password in logs" >&2; exit 1; }
token=$(curl -fsS -H 'Content-Type: application/json' \
  -d "{\"username\":\"admin\",\"password\":\"$password\"}" "$base/api/login" |
  sed -n 's/.*"token":"\([^"]*\)".*/\1/p')
[ -n "$token" ] || { echo "login failed" >&2; exit 1; }
auth=(-H "Authorization: Bearer $token")

step "uploading and downloading a file"
curl -fsS "${auth[@]}" --data-binary 'hello from the smoke test' "$base/api/files/upload?path=smoke/test.txt"
curl -fsS "${auth[@]}" "$base/api/files?path=smoke" | grep -q '"name":"test.txt"'
[ "$(curl -fsS "${auth[@]}" "$base/api/files/download?path=smoke/test.txt")" = 'hello from the smoke test' ]

step "checking the web UI"
curl -fsS "$base/" | grep -q '/app.js'

step "checking the database persisted to /data"
docker exec "$name" /usr/local/bin/filebrowser users list | grep -q admin

echo "smoke test passed"
