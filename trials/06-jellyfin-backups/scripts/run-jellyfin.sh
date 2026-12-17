#!/usr/bin/env bash
# Starts a throwaway Jellyfin in Docker for the trial: fresh config and cache folders, the generated
# media mounted read-only, the port bound to 127.0.0.1 only.
# Usage: run-jellyfin.sh <version> <host-port> <work-dir> [media-dir]
# Set JF_NAME to pick another container name (it must start with rustfin-trial-).
# Removing it again: docker rm -f rustfin-trial-jf-<version>
set -euo pipefail
ver=${1:?version}
port=${2:?host port}
work=${3:?work dir}
media=${4:-$work/media}
docker=${DOCKER:-docker}
name=${JF_NAME:-rustfin-trial-jf-$ver}
mkdir -p "$work/jf-$ver/config" "$work/jf-$ver/cache"
$docker run -d --name "$name" --user "$(id -u):$(id -g)" \
  -p "127.0.0.1:$port:8096" \
  -v "$work/jf-$ver/config:/config" \
  -v "$work/jf-$ver/cache:/cache" \
  -v "$media:/media:ro" \
  ${JF_MEMORY:+--memory "$JF_MEMORY"} \
  "jellyfin/jellyfin:$ver" >/dev/null
# It answers once, then 503 "is loading" for a few seconds, so wait for three answers in a row.
ok=0
for _ in $(seq 1 120); do
  if curl -fs "http://127.0.0.1:$port/System/Info/Public" >/dev/null 2>&1; then ok=$((ok + 1)); else ok=0; fi
  if [ "$ok" -ge 3 ]; then
    echo "$name up on 127.0.0.1:$port"
    exit 0
  fi
  sleep 1
done
echo "$name did not answer within 120 s" >&2
exit 1
