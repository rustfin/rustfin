#!/usr/bin/env bash
# Checks an image (and the plain Linux program inside dist/) the way owners would run them. CI runs it on both processors.
set -euo pipefail
image=$1 program=$2
dir=$(mktemp -d)
clean_up() {
  docker rm -f smoke >/dev/null 2>&1 || true
  docker volume rm -f smoke-config >/dev/null 2>&1 || true
  docker network rm smoke6 >/dev/null 2>&1 || true
  sudo ip netns del visitor 2>/dev/null || true
  sudo rm -rf "$dir" # Some files in it belong to the containers' users.
}
trap clean_up EXIT

# Asking GitHub is for the one check that is about it.
no_updates=(-e RUSTFIN_UPDATES__CHECK=false)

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

code_in() { grep -oE '([0-9A-Z]{4}-){3}[0-9A-Z]{4}'; }
console() { docker logs smoke 2>/dev/null; } # Without stderr, which is the log.

# Usage: comes_from <what> <expected> <address> [command to run curl with]
comes_from() {
  what=$1 expected=$2 address=$3
  shift 3
  said=$("$@" curl -gfsS "http://$address:8420/v1/setup" | jq -r '.refused // "home"')
  echo "$what: $said"
  [ "$said" = "$expected" ] || { echo "expected $expected" >&2; failed=1; }
}

stops_cleanly() {
  docker stop -t 10 smoke >/dev/null
  code=$(docker inspect -f '{{.State.ExitCode}}' smoke)
  [ "$code" = 0 ] || { docker logs smoke; echo "exit code $code (137 means it ignored the stop signal)" >&2; return 1; }
}

echo "== as it comes: user 1000, a named volume, and the data is still there after a new container"
for run in first second; do
  docker run -d --name smoke "${no_updates[@]}" -v smoke-config:/config "$image" >/dev/null
  healthy "defaults"
  [ "$(docker exec smoke id -u)" = 1000 ]
  web_app
  console >"$dir/$run-console"
  if docker logs smoke 2>&1 | grep "inside the container"; then echo "the volume was not seen" >&2; exit 1; fi
  stops_cleanly
  docker cp smoke:/config "$dir/$run" >/dev/null
  docker rm smoke >/dev/null
done
server_id() { sqlite3 "$dir/$1/rustfin.db" 'SELECT id FROM server'; }
[ -n "$(server_id first)" ] && [ "$(server_id first)" = "$(server_id second)" ]
code=$(code_in <"$dir/first-console")
[ "$(code_in <"$dir/second-console")" = "$code" ]

echo "== looking for updates: with the list of certificates in the image"
docker run -d --name smoke "$image" >/dev/null
docker exec smoke test -s /etc/ssl/certs/ca-certificates.crt
for _ in $(seq 60); do
  rm -rf "$dir/updates"
  docker cp smoke:/config "$dir/updates" >/dev/null
  # Empty until the job has ended. The copy can also be of a moment in the middle of a write.
  said=$(sqlite3 "$dir/updates/rustfin.db" \
    "SELECT iif(failures = 0, 'it worked', error) FROM jobs WHERE name = 'look for updates'" 2>/dev/null) || said=
  [ -n "$said" ] && break
  sleep 1
done
echo "$said"
# The only real request to GitHub in all tests. It can refuse a machine that many people share, or be down.
if ! grep -qE '^it worked$|^GitHub answered (403|429|5[0-9][0-9])( |$)' <<<"$said"; then
  echo "looking for updates doesn't work" >&2
  exit 1
fi
docker rm -f smoke >/dev/null

echo "== setup: the code, and whether Docker $(docker version -f '{{.Server.Version}}') shows who is asking"
# A machine of its own, as far as Docker can tell, with addresses that are not at home.
sudo ip netns add visitor
sudo ip link add smoke-visitor type veth peer name eth0 netns visitor
sudo ip addr add 203.0.113.1/24 dev smoke-visitor
sudo ip addr add 2001:db8:5::1/64 dev smoke-visitor nodad
sudo ip link set smoke-visitor up
visitor=(sudo ip netns exec visitor)
"${visitor[@]}" ip addr add 203.0.113.2/24 dev eth0
"${visitor[@]}" ip addr add 2001:db8:5::2/64 dev eth0 nodad
"${visitor[@]}" ip link set eth0 up
runner=$(ip -j route get 192.0.2.1 | jq -r '.[0].prefsrc')
docker network create --ipv6 smoke6 >/dev/null
failed=0
# An IPv6 visitor can only be told from others where the network has IPv6 too.
while read -r network ipv6 opened; do
  docker run -d --name smoke "${no_updates[@]}" --network "$network" -p 8420:8420 "$image" >/dev/null
  healthy "$network"
  said=$(console)
  docker logs smoke 2>&1 | grep "is inside the container"
  code=$(code_in <<<"$said")
  echo "-- network $network"
  comes_from "IPv4, this machine's own address" home "$runner"
  comes_from "IPv4, another machine" outside 203.0.113.1 "${visitor[@]}"
  comes_from "IPv4, this machine's localhost" not_sure 127.0.0.1
  comes_from "IPv6, this machine's localhost" not_sure "[::1]"
  comes_from "IPv6, another machine" "$ipv6" "[2001:db8:5::1]" "${visitor[@]}"
  [ "$(docker exec smoke rustfin setup-code | code_in)" = "$code" ]
  echo "-- after rustfin setup-code"
  comes_from "IPv4, another machine" outside 203.0.113.1 "${visitor[@]}"
  comes_from "IPv4, this machine's localhost" home 127.0.0.1
  comes_from "IPv6, another machine" "$opened" "[2001:db8:5::1]" "${visitor[@]}"
  docker rm -f smoke >/dev/null
done <<'NETWORKS'
bridge not_sure home
smoke6 outside outside
NETWORKS
[ "$failed" = 0 ]

echo "== a backup, and a restore that starts again in place"
docker run -d --name smoke "${no_updates[@]}" -v smoke-config:/config "$image" >/dev/null
healthy "before the backup"
password="seven green lamps by the harbour"
recover() { docker exec -i smoke rustfin recover-admin "$1" <<<"$password"; }
accounts() { docker cp smoke:/config/access-record.json - | tar -xO | jq '.accounts | length'; }
recover alex
backup=$(docker exec smoke rustfin backup | grep -oE '[^/]+\.zip$')
recover sam
[ "$(accounts)" = 2 ]
docker exec -i smoke rustfin restore "$backup" <<<yes
for _ in $(seq 60); do
  grep -q "the backup is restored" <<<"$(docker logs smoke 2>&1)" && docker exec smoke rustfin health 2>/dev/null && break
  sleep 1
done
docker logs smoke 2>&1 | grep "the backup is restored"
healthy "after the restore"
[ "$(docker inspect -f '{{.RestartCount}}' smoke)" = 0 ]
docker cp smoke:/config "$dir/restored" >/dev/null
[ "$(sqlite3 "$dir/restored/rustfin.db" 'SELECT group_concat(name) FROM accounts')" = alex ]
stops_cleanly
docker rm smoke >/dev/null

echo "== HTTPS with the owner's own files, on a network of Docker's and on the machine's own"
name=tv.example.com
mkdir "$dir/own"
openssl req -x509 -newkey rsa:2048 -nodes -days 90 -subj "/CN=$name" -addext "subjectAltName=DNS:$name" \
  -keyout "$dir/own/key.pem" -out "$dir/own/certificate.pem" 2>/dev/null
chmod 644 "$dir/own/key.pem" # For user 1000 in the container.
https_on=(-e RUSTFIN_HTTPS__NAME=$name -v "$dir/own:/own:ro"
  -e RUSTFIN_HTTPS__CERTIFICATE=/own/certificate.pem -e RUSTFIN_HTTPS__KEY=/own/key.pem)
# It trusts nothing but that certificate. The port only answers once the server has read the files.
ask=(curl -fsS --retry 30 --retry-all-errors --retry-delay 1 --cacert "$dir/own/certificate.pem")
place='.refused // "home"'
while read -r expected options; do
  echo "-- docker run $options"
  # shellcheck disable=SC2086 # Several options.
  docker run -d --name smoke "${no_updates[@]}" "${https_on[@]}" $options "$image" >/dev/null
  healthy "$options"
  here=("${ask[@]}" --resolve "$name:8421:$runner")
  said=$("${here[@]}" "https://$name:8421/v1/setup" | jq -r "$place")
  echo "this machine's own address: $said"
  [ "$said" = home ]
  said=$("${visitor[@]}" "${ask[@]}" --resolve "$name:8421:203.0.113.1" "https://$name:8421/v1/setup" | jq -r "$place")
  echo "another machine: $said"
  [ "$said" = outside ]
  recover alex
  admin=$("${here[@]}" "https://$name:8421/v1/tokens" --json "{\"name\": \"alex\", \"password\": \"$password\"}" | jq -r .token)
  said=$("${here[@]}" "https://$name:8421/v1/https" -H "Authorization: Bearer $admin")
  jq -c . <<<"$said"
  [ "$(jq -r .certificate.from <<<"$said")" = own_files ]
  # Without the setting, only a container on the machine's own network can know it.
  [ "$(jq -r .home_address <<<"$said")" = "$expected" ]
  docker rm -f smoke >/dev/null
done <<CASES
null -p 8421:8421
$runner -p 8421:8421 -e RUSTFIN_HTTPS__HOME_ADDRESS=$runner
$runner --network host
CASES

echo "== what outside access finds, on a network of Docker's and on the machine's own"
# Never `on` with the machine's own network: it would ask the router of whoever runs this.
while read -r mode needs_host options; do
  echo "-- $mode, docker run $options"
  # shellcheck disable=SC2086 # Several options.
  docker run -d --name smoke "${no_updates[@]}" "${https_on[@]}" -e "RUSTFIN_HTTPS__OUTSIDE_ACCESS=$mode" $options "$image" >/dev/null
  healthy "$options"
  recover alex
  here=("${ask[@]}" --resolve "$name:8421:$runner")
  admin=$("${here[@]}" "https://$name:8421/v1/tokens" --json "{\"name\": \"alex\", \"password\": \"$password\"}" | jq -r .token)
  for _ in $(seq 60); do
    # Refused while it runs. It can have looked before there was an admin.
    curl -s -o /dev/null -X POST --cacert "$dir/own/certificate.pem" --resolve "$name:8421:$runner" \
      -H "Authorization: Bearer $admin" "https://$name:8421/v1/jobs/look%20after%20outside%20access/start"
    sleep 1
    said=$("${here[@]}" "https://$name:8421/v1/outside-access" -H "Authorization: Bearer $admin")
    [ "$(jq '.looked_at != null and .problem.problem != "setup_not_finished"' <<<"$said")" = true ] && break
  done
  jq -c 'del(.records)' <<<"$said"
  [ "$(jq -c '[.looked_at != null, .problem.problem == "needs_host_network"]' <<<"$said")" = "[true,$needs_host]" ]
  # `on` opened nothing, and by hand the server never does.
  [ "$(jq .open.asked <<<"$said")" = null ]
  docker cp smoke:/config/outside-access.json - | tar -xO | jq -e '.held == []' >/dev/null
  docker rm -f smoke >/dev/null
done <<CASES
on true -p 8421:8421
by_hand false --network host
by_hand false -p 8421:8421 -e RUSTFIN_HTTPS__HOME_ADDRESS=$runner
CASES

echo "== FFmpeg: with its license, and without parts that nobody may pass on"
docker run --rm --entrypoint sh "$image" -c 'cd /usr/share/doc/ffmpeg && grep -q "GNU GENERAL PUBLIC LICENSE" LICENSE.txt && cat SOURCE.txt'
said=$(docker run --rm --entrypoint ffmpeg "$image" -version)
if grep -q enable-nonfree <<<"$said"; then echo "this FFmpeg may not be passed on" >&2; exit 1; fi

echo "== as a careful owner: another user, read-only program files and media, no extra rights"
mkdir "$dir/config" "$dir/media" && sudo chown 12345:23456 "$dir/config"
# In a form that no browser plays as it is.
docker run --rm --entrypoint ffmpeg --user "$(id -u):$(id -g)" -v "$dir/media:/media" "$image" -v error \
  -f lavfi -i testsrc2=s=1280x720:r=24:d=14 -f lavfi -i sine=d=14 -c:v libx265 -preset ultrafast -x265-params log-level=none \
  -c:a ac3 "/media/Test Pattern (2020).mkv"
chmod -R a+rX "$dir/media"
docker run -d --name smoke "${no_updates[@]}" --user 12345:23456 --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v "$dir/config:/config" -v "$dir/media:/media:ro" --tmpfs /cache:mode=1777 --tmpfs /transcode:mode=1777 "$image" >/dev/null
healthy "read-only"
[ -z "$(sudo find "$dir/config" -mindepth 1 ! \( -uid 12345 -gid 23456 \))" ]
echo "-- a film that has to be converted"
recover alex
address=http://$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' smoke):8420
admin=$(curl -fsS "$address/v1/tokens" --json "{\"name\": \"alex\", \"password\": \"$password\"}" | jq -r .token)
as_admin=(curl -fsS -H "Authorization: Bearer $admin")
"${as_admin[@]}" "$address/v1/libraries" --json '{"name": "Films", "kind": "films", "folders": ["/media"]}' >/dev/null
for _ in $(seq 60); do
  film=$("${as_admin[@]}" "$address/v1/titles" | jq -r '.titles[0].id // empty')
  [ -n "$film" ] && break
  sleep 1
done
[ -n "$film" ] || { docker logs smoke; echo "the film was not found" >&2; exit 1; }
started=$("${as_admin[@]}" "$address/v1/me/playback" --json "{\"title_id\": \"$film\"}")
jq -c 'del(.address)' <<<"$started"
[ "$(jq -r .way <<<"$started")" = both ]
playlist=$address$(jq -r .address <<<"$started")
grep -q '^3\.ts?v=' <<<"$(curl -fsS "$playlist")"
# The last one too, for which FFmpeg starts again.
for part in 0 3; do
  curl -fsS -o "$dir/part" "${playlist%index.m3u8}$part.ts"
  said=$(docker exec -i smoke ffprobe -v error -show_entries stream=codec_name -of csv=p=0 -f mpegts - <"$dir/part" | sort -u | xargs)
  echo "part $part: $said"
  [ "$said" = "aac h264" ]
done
"${as_admin[@]}" -X DELETE "$address/v1/me/playback/$(jq -r .id <<<"$started")"
[ -z "$(docker exec smoke find /transcode -type f)" ]
stops_cleanly
docker rm smoke >/dev/null

echo "== a folder it can't write to is named"
sudo chown 0:0 "$dir/config" && sudo chmod 755 "$dir/config"
if said=$(docker run --rm -v "$dir/config:/config" "${no_updates[@]}" "$image" 2>&1); then echo "it started" >&2; exit 1; fi
grep -q "can't write to /config" <<<"$said" || { echo "$said" >&2; exit 1; }

echo "== the plain Linux program on Debian 12"
docker run --rm -v "$PWD/$program:/rustfin:ro" -e HOME=/tmp "${no_updates[@]}" debian:12-slim sh -c '
  /rustfin & for _ in $(seq 30); do /rustfin health 2>/dev/null && exit 0; sleep 1; done; exit 1'
echo "all good"
