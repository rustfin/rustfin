#!/usr/bin/env bash
# Runs the real program with HTTPS at home, in a network namespace without a way out: a test certificate
# authority (Pebble) takes the place of Let's Encrypt, and stand-ins.py that of Cloudflare and of all DNS.
# The program is the same as everywhere: only names, addresses and the list of trusted certificates differ.
# Needs Linux, sudo for the namespace, and curl, jq, openssl and python3. It gets FFmpeg, as the tests do.
set -euo pipefail
# A usual one, or the check on the rights of files would pass by itself.
umask 022

token=good-token-MARKED name=tv.example.com password="seven green lamps by the harbour"
home_address=192.168.77.2

# The part outside: builds everything, and makes the namespace.
if [ $# = 0 ]; then
  cd "$(dirname "$0")/.."
  cargo build --locked
  scripts/ffmpeg.sh
  dir=$(mktemp -d)
  # A name of its own, because another run can go on at the same time.
  namespace=rf-https-${dir##*.} is_made=
  clean_up() {
    if [ -n "$is_made" ]; then
      sudo ip netns pids "$namespace" | xargs -r sudo kill 2>/dev/null || true
      sudo ip netns del "$namespace"
    fi
    rm -rf "$dir"
  }
  trap clean_up EXIT
  trap 'exit 1' INT TERM
  if [ -n "${PEBBLE:-}" ]; then
    cp "$PEBBLE" "$dir/pebble"
  else
    curl -fsSL -o "$dir/pebble.tar.gz" \
      https://github.com/letsencrypt/pebble/releases/download/v2.10.3/pebble-linux-amd64.tar.gz
    echo "7e33cf3e426b67e9e647c44e8cc91683caa8ab331f7a99e5e27fcee291c4c7e2  $dir/pebble.tar.gz" | sha256sum -c --quiet
    tar -xzf "$dir/pebble.tar.gz" -C "$dir" --strip-components=3 pebble-linux-amd64/linux/amd64/pebble
  fi
  chmod +x "$dir/pebble"
  sudo ip netns add "$namespace"
  is_made=1
  sudo ip netns exec "$namespace" unshare --mount "$PWD/scripts/check-https.sh" "$dir" "$(id -u)" "$(id -g)"
  exit
fi

dir=$1
# As root, in the namespace and with mounts of its own: names and addresses. Then never as root again.
if [ $# = 3 ]; then
  ip link set lo up
  ip address add $home_address/32 dev lo
  ip address add 1.1.1.1/32 dev lo
  ip route add default dev lo src $home_address
  sysctl -qw net.ipv4.ip_unprivileged_port_start=0
  printf '%s\n' "127.0.0.1 localhost" "127.0.0.1 api.cloudflare.com acme-v02.api.letsencrypt.org" >"$dir/hosts"
  echo "nameserver 127.0.0.1" >"$dir/resolv.conf"
  echo "hosts: files dns" >"$dir/nsswitch.conf"
  for file in hosts resolv.conf nsswitch.conf; do
    mount --bind "$dir/$file" "$(realpath "/etc/$file")"
  done
  exec setpriv --reuid "$2" --regid "$3" --clear-groups --no-new-privs "$0" "$dir"
fi

cd "$dir"
rustfin=$(dirname "$0")/../target/debug/rustfin ffmpeg=$(realpath "$(dirname "$0")/../target/ffmpeg/ffmpeg")
say() { echo "== $1"; }
fail() {
  echo "FAILED: $1" >&2
  tail -n 40 stand-ins.log pebble.log console log >&2 || true
  exit 1
}
# Usage: until_ok <what> <command...>. A minute is far more than any of it takes.
until_ok() {
  local what=$1
  shift
  for _ in $(seq 300); do
    "$@" >/dev/null 2>&1 && return
    sleep 0.2
  done
  fail "$what"
}
is() { [ "$2" = "$3" ] || fail "$1: got '$2', not '$3'"; }

certificate() { # <file> <names>, signed by the test's own authority.
  openssl req -newkey rsa:2048 -nodes -keyout "$1.key" -subj "/CN=$1" -out "$1.csr" 2>/dev/null
  openssl x509 -req -in "$1.csr" -CA ca.pem -CAkey ca.key -days 90 -out "$1.pem" \
    -extfile <(echo "subjectAltName=$2") 2>/dev/null
}
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -subj "/CN=Test authority" -days 90 -out ca.pem 2>/dev/null
certificate stand-ins "DNS:api.cloudflare.com,DNS:acme-v02.api.letsencrypt.org,IP:1.1.1.1"
certificate own "DNS:$name"

python3 "$(dirname "$0")/stand-ins.py" "$dir" "$token" example.com >stand-ins.log 2>&1 &
cat >pebble.json <<JSON
{"pebble": {"listenAddress": "127.0.0.1:14000", "managementListenAddress": "127.0.0.1:15000",
  "certificate": "$dir/stand-ins.pem", "privateKey": "$dir/stand-ins.key", "httpPort": 80, "tlsPort": 443,
  "retryAfter": {"authz": 1, "order": 1}, "profiles": {"default": {"description": "", "validityPeriod": 7776000}}}}
JSON
# Every certificate needs a proof of its own here, or a renewal would mostly do without DNS.
PEBBLE_VA_NOSLEEP=1 PEBBLE_AUTHZREUSE=0 ./pebble -config pebble.json -dnsserver 127.0.0.1:53 >pebble.log 2>&1 &
until_ok "the stand-ins start" grep -q ready stand-ins.log
until_ok "Pebble starts" curl -fsSk -o root.pem https://127.0.0.1:15000/roots/0

# As the owner at the DNS host.
cloudflare() {
  curl -fsS --cacert ca.pem -H "Authorization: Bearer $token" "https://api.cloudflare.com/client/v4/zones/zone/dns_records$1" "${@:2}"
}
records() { cloudflare "?name=$1&type=$2" | jq -r '[.result[].content] | sort | join(" ")'; }
add_record() { cloudflare "" --json "{\"name\": \"$1\", \"type\": \"$2\", \"content\": \"$3\", \"proxied\": false}" >/dev/null; }
leads_to() { [ "$(records $name A)" = "$1" ]; }
empty() { for id in $(cloudflare "?name=$1&type=$2" | jq -r '.result[].id'); do cloudflare "/$id" -X DELETE >/dev/null; done; }

export SSL_CERT_FILE=$dir/ca.pem RUSTFIN_UPDATES__CHECK=false RUSTFIN_FOLDERS__CONFIG=$dir/config \
  RUSTFIN_FOLDERS__CACHE=$dir/cache RUSTFIN_FOLDERS__TRANSCODE=$dir/transcode RUSTFIN_LOG__LEVEL=trace \
  RUSTFIN_FFMPEG_PATH=$ffmpeg
start() {
  "$@" "$rustfin" >>console 2>>log &
  server=$!
  until_ok "the server starts" curl -fsS http://$home_address:8420/health
}
stop() {
  kill "$server"
  timeout 10 tail -s 0.1 --pid "$server" -f /dev/null || fail "it did not stop in 10 seconds"
  wait "$server" || fail "it did not stop cleanly"
}
v1() { curl -fsS -X "$1" "http://$home_address:8420/v1/$2" -H "Authorization: Bearer $admin" ${3:+--json "$3"}; }
sign_in() {
  admin=$(curl -fsS "http://$home_address:8420/v1/tokens" --json "{\"name\": \"alex\", \"password\": \"$password\"}" | jq -r .token)
}
https() { curl -sS --connect-timeout 5 --cacert "${trust:-root.pem}" "https://$name:8421$1" "${@:2}"; }
problems() { v1 GET https | jq -r '[.problems[].problem] | join(" ")'; }
warnings() { v1 GET warnings | jq -r '[.[] | select(.kind != "backups_on_same_disk") | .problem // .kind] | join(" ")'; }
database() { # <change>
  python3 - "$dir" "$1" <<'PYTHON'
import sqlite3, sys
db = sqlite3.connect(f"{sys.argv[1]}/config/rustfin.db", timeout=10)
db.execute(sys.argv[2])
db.commit()
PYTHON
}
job() { v1 POST "jobs/$(jq -rn --arg job "$1" '$job | @uri')/start"; }
renewal() { v1 GET jobs | jq -e ".[] | select(.name == \"renew the certificate\") | $1"; }
warns() { [ "$(warnings)" = "$1" ]; }
serial() { openssl s_client -connect $home_address:8421 -servername $name </dev/null 2>/dev/null | openssl x509 -noout -serial; }

say "without HTTPS nothing listens there"
start env
echo "$password" | "$rustfin" recover-admin alex >/dev/null
sign_in
is "it is off" "$(v1 GET https | jq .is_on)" false
if https /health -o /dev/null 2>/dev/null; then fail "something answers on 8421"; fi

say "rustfin https: a wrong token, a name that is taken, and taking it over"
set_up() { printf '%s\n' "$@" | "$rustfin" https 2>&1; }
# JSON writes this one in another way.
if said=$(set_up $name 'wrong-"\MARKED'); then fail "it took a wrong token"; fi
grep -q "refuses the token.*HTTP 403, code 9109$" <<<"$said" || fail "it said: $said"
if grep -q MARKED <<<"$said"; then fail "it repeats the token"; fi
if said=$(set_up tv.example.net $token); then fail "it took another domain"; fi
grep -q "has no domain" <<<"$said" || fail "it said: $said"
add_record $name A 203.0.113.9
said=$(set_up $name $token no)
grep -q "A 203.0.113.9" <<<"$said" || fail "it said: $said"
is "it is still theirs" "$(records $name A)" 203.0.113.9
if [ -e config/secrets ] || [ -e config/rustfin.toml ]; then fail "it saved something"; fi
if RUSTFIN_HTTPS__NAME=$name set_up $name $token >/dev/null; then fail "a variable wins, and it didn't say so"; fi
install -m 444 /dev/null locked.toml
if said=$(RUSTFIN_CONFIG=$dir/locked.toml set_up $name $token yes); then fail "it can't have saved the name"; fi
grep -q "can't write its settings file" <<<"$said" || fail "it said: $said"
if [ -e config/secrets ]; then fail "it saved the token without the name"; fi
if [ "$(id -u)" = 0 ]; then fail "root may write anywhere, so this shows nothing"; fi
said=$(set_up $name $token no)
grep -q "A 203.0.113.9" <<<"$said" || fail "it took the record over without the name"
set_up $name $token yes >/dev/null
is "nothing is left of trying it out" "$(records _acme-challenge.example.com TXT)" ""

say "the first certificate, and the name's address"
# In place, as an admin does it.
v1 POST restart
has_proof() { [ -n "$(records _acme-challenge.example.com TXT)" ]; }
until_ok "the server proves the domain" has_proof
stop # Right in the middle, so the proof is left behind.
has_proof || fail "nothing was left, so this shows nothing"
start env
sign_in
until_ok "the name leads here" leads_to "$home_address"
until_ok "there is a certificate" https /health -f
is "no problem" "$(problems)" ""
is "no warning" "$(warnings)" ""
is "the proof is gone" "$(records _acme-challenge.example.com TXT)" ""
is "rights of the secrets" "$(stat -c %a config/secrets config/secrets/* | sort -u | paste -sd " ")" "600 700"

say "what works over HTTP/2"
is "HTTP/2, and HTTPS only from now on" \
  "$(https /health -o /dev/null -w '%{http_version} %header{strict-transport-security}')" "2 max-age=2592000"
is "not over http://" "$(curl -sS http://$home_address:8420/health -o /dev/null -w '%header{strict-transport-security}')" ""
is "not for another name that leads here" \
  "$(https /health -H "Host: nas.example.com:8421" -o /dev/null -w '%{http_code}%header{strict-transport-security}')" 200
page=(-H "Origin: https://$name:8421" -H "Sec-Fetch-Site: same-origin")
https /v1/sign-in -f "${page[@]}" -c cookies --json "{\"name\": \"alex\", \"password\": \"$password\"}" >/dev/null
grep -q __Host-rustfin cookies || fail "the cookie is not one for HTTPS"
mkdir films
# In a form that every browser plays as it is.
"$ffmpeg" -v error -nostdin -f lavfi -i testsrc2=s=320x180:r=24:d=2 -f lavfi -i sine=d=2 -c:v libx264 -pix_fmt yuv420p \
  -c:a aac "films/Test Pattern (2020).mp4"
films="{\"name\": \"Films\", \"kind\": \"films\", \"folders\": [\"$dir/films\"]}"
is "a change with the cookie" "$(https /v1/libraries -b cookies "${page[@]}" --json "$films" -o /dev/null -w '%{http_code}')" 201
is "one from another website" "$(https /v1/libraries -b cookies -H "Origin: https://evil.example" --json "$films" -o /dev/null -w '%{http_code}')" 403
head -c 2000000 /dev/zero >big
is "a body that is too large" "$(https /v1/tokens -H "Content-Type: application/json" --data-binary @big -o /dev/null -w '%{http_code}')" 413
has_film() { v1 GET titles | jq -e '.titles[0].id'; }
until_ok "the server finds the film" has_film
film=$(v1 POST me/playback "{\"title_id\": $(has_film)}" | jq -r .address)
# Every MP4 begins with its kind.
is "a part of a film" "$(https "$film" -H "Range: bytes=4-7" -w ' %{http_code}')" "ftyp 206"
grep -q '/s/{pass}/video.*status=206' log || fail "the request is not in the log"
# Begins HTTP/2 and then asks for nothing.
python3 - $home_address <<'PYTHON' || fail "a silent visitor keeps the connection"
import socket, ssl, sys
tls = ssl._create_unverified_context()
tls.set_alpn_protocols(["h2"])
with tls.wrap_socket(socket.create_connection((sys.argv[1], 8421))) as visitor:
    assert visitor.selected_alpn_protocol() == "h2"
    visitor.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" + bytes([0, 0, 0, 4, 0, 0, 0, 0, 0]))
    visitor.settimeout(60)
    try:
        while visitor.recv(4096):
            pass
    except (ConnectionError, ssl.SSLError):
        pass
PYTHON

say "a renewal while the server runs, and an open stream goes on"
first=$(serial)
cp config/secrets/acme-account.json account
https /v1/live -N -H "Authorization: Bearer $admin" >live 2>&1 &
stream=$!
until_ok "the stream begins" grep -q hello live
v1 GET https >/dev/null
# Let's Encrypt can ask for a certificate to be renewed at once.
openssl s_client -connect $home_address:8421 -servername $name </dev/null 2>/dev/null | openssl x509 >served.pem
now='{"suggestedWindow": {"start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z"}}'
jq -n --rawfile certificate served.pem --arg now "$now" '{Certificate: $certificate, ARIResponse: $now}' |
  curl -fsSk https://127.0.0.1:15000/set-renewal-info/ --data-binary @- >/dev/null
job "renew the certificate"
is_new() { [ -n "$(serial)" ] && [ "$(serial)" != "$first" ]; }
until_ok "there is a new certificate" is_new
size=$(stat -c %s live)
grew() { [ "$(stat -c %s live)" -gt "$size" ]; }
until_ok "the stream goes on" grew
kill -0 $stream || fail "the stream ended"
cmp account config/secrets/acme-account.json || fail "it made another account at Let's Encrypt"
is "the proof is gone" "$(records _acme-challenge.example.com TXT)" ""

say "a new token: a wrong one is refused and the old one stays"
is "the answer" "$(curl -sS -X PUT "http://$home_address:8420/v1/https/dns-token" -H "Authorization: Bearer $admin" \
  --json '{"token": "wrong-\"\\MARKED"}' | jq -r .error)" conflict
is "the saved token" "$(head -n 1 config/secrets/dns-token)" $token
v1 PUT https/dns-token "{\"token\": \"$token\"}"

say "a router that hides the name"
database "UPDATE dns_records SET changed_at = changed_at - 2 * 60 * 60 * 1000"
is_idle() { ! v1 GET jobs | jq -e 'any(.is_running)'; }
until_ok "the jobs end" is_idle
touch hide-names
job "keep the server's name right"
until_ok "a warning" warns name_not_found_at_home
rm hide-names
until_ok "the job ends" is_idle
job "keep the server's name right"
until_ok "it goes away" warns ""

say "no secret where it doesn't belong"
v1 POST backups >/dev/null
stop # With the stream still open.
wait $stream || true
key=$(sed -n '/PRIVATE KEY/{n;p;q}' config/secrets/certificate.pem)
account=$(jq -r .key_pkcs8 config/secrets/acme-account.json)
[ -n "$key" ] && [ "$account" != null ]
mkdir unpacked
python3 -m zipfile -e config/backups/*.zip unpacked
if grep -rlaF -e MARKED -e "$key" -e "$account" --exclude-dir secrets config unpacked log console cache transcode; then
  fail "a secret is in the files above"
fi

say "a DNS host that doesn't answer is no problem while the records are right, also after a restart"
is_silent() {
  v1 GET jobs | jq -e '.[] | select(.name == "keep the server'"'"'s name right") | .last_error | contains("The DNS host doesn")'
}
for _ in 1 2; do
  start env HTTPS_PROXY=http://127.0.0.1:9 # Nobody is there.
  sign_in
  until_ok "the job fails" is_silent
  is "no problem" "$(problems)" ""
  stop
done
if grep "The DNS host doesn't answer" log | grep -v "As far as the server knows"; then fail "it warned"; fi

say "a record that someone edited is theirs, and there is no first certificate for a name that is taken"
empty $name A
add_record $name A 203.0.113.9
start env
sign_in
until_ok "a warning" warns name_taken
# The certificate from before still counts, though the name leads elsewhere.
https /health -f --resolve "$name:8421:$home_address" >/dev/null
stop
rm config/secrets/certificate.pem
orders() { grep -c /order-plz stand-ins.log; } # Pebble's address for a new order.
before=$(orders)
start env
sign_in
until_ok "it says why there is no certificate" renewal '.last_error | contains("has a DNS record that this server")'
stop
is "no new order" "$(orders)" "$before"
is "it is still theirs" "$(records $name A)" 203.0.113.9

say "a restart doesn't end the wait after failures, and rustfin https does"
# So often that the next try is an hour away.
database "UPDATE jobs SET failures = 10 WHERE name = 'renew the certificate'"
start env
sign_in
until_ok "the other job has looked" warns name_taken
renewal '.next_run_at - .last_run_at == 60 * 60 * 1000' >/dev/null || fail "it tried again at once"
stop
# Let's Encrypt doesn't know this account any more.
jq '.id += "0"' config/secrets/acme-account.json >other-account
cat other-account >config/secrets/acme-account.json
set_up $name $token yes >/dev/null
# As if a run with the old token had still been going on, and failed after that.
database "UPDATE jobs SET failed_at = unixepoch() * 1000, failures = 10 WHERE name = 'renew the certificate'"
start env
sign_in
until_ok "the name leads here again" leads_to "$home_address"
until_ok "Let's Encrypt refuses the account" renewal '.last_error | contains("accountDoesNotExist")'
until_ok "the jobs end" is_idle
job "renew the certificate"
until_ok "there is a certificate, from a new account" https /health -f

say "files of the owner's own"
stop
# As if a stop in the middle of a proof had left it.
add_record _acme-challenge.example.com TXT '\"left\"' # In quotes, as the library sends it.
database "INSERT INTO dns_records (host, name, kind, content) VALUES ('cloudflare', '_acme-challenge.example.com', 'TXT', 'left')"
cp own.key good.key
start env RUSTFIN_HTTPS__CERTIFICATE="$dir/own.pem" RUSTFIN_HTTPS__KEY="$dir/own.key"
sign_in
trust=ca.pem https /health -f >/dev/null
no_proof() { ! has_proof; }
until_ok "the proof that was left goes" no_proof
is "where it is from" "$(v1 GET https | jq -r .certificate.from)" own_files
said=$(RUSTFIN_HTTPS__CERTIFICATE="$dir/own.pem" RUSTFIN_HTTPS__KEY="$dir/own.key" set_up $name $token)
grep -q "take both settings out" <<<"$said" || fail "it said: $said"
grep -q "Saved.*goes on using the files" <<<"$said" || fail "it said: $said"
cp ca.key own.key
job "renew the certificate"
until_ok "a warning about a key that doesn't fit" warns certificate_files
trust=ca.pem https /health -f >/dev/null

say "without those files their problem goes with the next start, and the job doesn't wait"
until_ok "the jobs end" is_idle
stop
database "UPDATE jobs SET failures = 10 WHERE name = 'renew the certificate'"
start env
sign_in
is "no problem from before" "$(problems)" ""
until_ok "the job has run" renewal '.last_run_at != null and .last_error == null'
is "where it is from now" "$(v1 GET https | jq -r .certificate.from)" lets_encrypt

say "a DNS host whose answer is not what it did"
until_ok "the jobs end" is_idle
stop
empty $name A
touch say-no-with-200
start env
sign_in
until_ok "a warning" warns dns_host_refused
is "a token that can't change anything is not saved" "$(curl -sS -o /dev/null -w '%{http_code}' -X PUT "http://$home_address:8420/v1/https/dns-token" \
  -H "Authorization: Bearer $admin" --json "{\"token\": \"$token\"}")" 409
rm say-no-with-200
touch fail-after-work
until_ok "the jobs end" is_idle
job "keep the server's name right"
until_ok "the warning goes" warns ""
rm fail-after-work
is "the name leads here" "$(records $name A)" "$home_address"

say "without a name its record goes"
v1 PATCH settings/https.name '{"value": null}' >/dev/null
stop
touch say-no-with-200
start env
sign_in
until_ok "a warning while it is still there" warns dns_host_refused
rm say-no-with-200
until_ok "the jobs end" is_idle
job "keep the server's name right"
until_ok "the record is gone" leads_to ""
stop

say "files and DNS by hand: a router that hides the name, and a port that isn't free"
rm config/secrets/dns-token
add_record $name A $home_address
touch hide-names
python3 -m http.server 8421 --directory "$(mktemp -d -p .)" >/dev/null 2>&1 &
until_ok "something has the port" curl -fsS http://$home_address:8421/
start env RUSTFIN_HTTPS__NAME=$name RUSTFIN_HTTPS__CERTIFICATE="$dir/own.pem" RUSTFIN_HTTPS__KEY="$dir/good.key"
sign_in
until_ok "both warnings" warns "port_not_free name_not_found_at_home"
rm hide-names
until_ok "the jobs end" is_idle
job "keep the server's name right"
until_ok "one is left" warns port_not_free
stop
echo "all of it works"
