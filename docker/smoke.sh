#!/usr/bin/env bash
# Checks an image (and the plain Linux program inside dist/) the way owners would run them. CI runs it on both processors.
set -euo pipefail
image=$1 program=$2
dir=$(mktemp -d)
clean_up() {
  docker rm -f smoke >/dev/null 2>&1 || true
  docker volume rm -f smoke-config >/dev/null 2>&1 || true
  sudo rm -rf "$dir" # Some files in it belong to the containers' users.
}
trap clean_up EXIT

healthy() {
  for _ in $(seq 60); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' smoke)" = healthy ] && return
    sleep 1
  done
  docker logs smoke
  echo "not healthy: $1" >&2
  return 1
}

# The page, and a script it names, so an image without the built files can't pass.
web_app() {
  address=http://$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' smoke):8420
  page=$(curl -fsS "$address/sign-in")
  script=$(grep -om1 '/_app/immutable/entry/start\.[^"]*\.js' <<<"$page") || { echo "no web app in the image" >&2; return 1; }
  curl -fsS -o /dev/null "$address$script"
}

stops_cleanly() {
  docker stop -t 10 smoke >/dev/null
  code=$(docker inspect -f '{{.State.ExitCode}}' smoke)
  [ "$code" = 0 ] || { docker logs smoke; echo "exit code $code (137 means it ignored the stop signal)" >&2; return 1; }
}

echo "== as it comes: user 1000, a named volume, and the data is still there after a new container"
for run in first second; do
  docker run -d --name smoke -v smoke-config:/config "$image" >/dev/null
  healthy "defaults"
  [ "$(docker exec smoke id -u)" = 1000 ]
  web_app
  stops_cleanly
  docker cp smoke:/config "$dir/$run" >/dev/null
  docker rm smoke >/dev/null
done
server_id() { sqlite3 "$dir/$1/rustfin.db" 'SELECT id FROM server'; }
[ -n "$(server_id first)" ] && [ "$(server_id first)" = "$(server_id second)" ]

echo "== as a careful owner: another user, read-only program files and media, no extra rights"
mkdir "$dir/config" "$dir/media" && sudo chown 12345:23456 "$dir/config"
docker run -d --name smoke --user 12345:23456 --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v "$dir/config:/config" -v "$dir/media:/media:ro" --tmpfs /cache:mode=1777 --tmpfs /transcode:mode=1777 "$image" >/dev/null
healthy "read-only"
[ -z "$(sudo find "$dir/config" -mindepth 1 ! \( -uid 12345 -gid 23456 \))" ]
stops_cleanly
docker rm smoke >/dev/null

echo "== a folder it can't write to is named"
sudo chown 0:0 "$dir/config" && sudo chmod 755 "$dir/config"
if said=$(docker run --rm -v "$dir/config:/config" "$image" 2>&1); then echo "it started" >&2; exit 1; fi
grep -q "can't write to /config" <<<"$said" || { echo "$said" >&2; exit 1; }

echo "== the plain Linux program on Debian 12"
docker run --rm -v "$PWD/$program:/rustfin:ro" -e HOME=/tmp debian:12-slim sh -c '
  /rustfin & for _ in $(seq 30); do /rustfin health 2>/dev/null && exit 0; sleep 1; done; exit 1'
echo "all good"
