#!/bin/sh
# Starts the server on a temporary folder and looks for answers that api/openapi.json doesn't mention:
# signed out, as a regular user and as an admin.
set -eu
cd "$(dirname "$0")/.."
cargo build --locked

folder=$(mktemp -d)
server=
trap 'kill $server 2>/dev/null || true; wait; rm -rf "$folder"' EXIT
trap 'exit 1' INT TERM

port=18420
export RUSTFIN_HTTP__ADDRESS=127.0.0.1 RUSTFIN_HTTP__PORT=$port
export RUSTFIN_FOLDERS__CONFIG="$folder/config" RUSTFIN_FOLDERS__CACHE="$folder/cache"
export RUSTFIN_FOLDERS__TRANSCODE="$folder/transcode"
target/debug/rustfin 2>"$folder/log" &
server=$!
# Its own log, not a request: another server could be the one that answers on this port.
until grep -q "is listening on" "$folder/log"; do
  kill -0 "$server" 2>/dev/null || { cat "$folder/log" >&2; exit 1; }
  sleep 0.1
done

address=http://127.0.0.1:$port/v1
admin_password="seven green lamps by the harbour" password="soupy tractor"
echo "$admin_password" | target/debug/rustfin recover-admin alex
post() { curl -sS --fail-with-body --json "$2" ${3:+-H "Authorization: Bearer $3"} "$address/$1"; }
token() { post tokens "{\"name\": \"$1\", \"password\": \"$2\"}" | sed 's/.*"token":"\([^"]*\)".*/\1/'; }
admin=$(token alex "$admin_password")
post accounts "{\"name\": \"sam\", \"role\": \"regular\", \"password\": \"$password\"}" "$admin" >/dev/null
regular=$(token sam "$password")

# Schemathesis reads event streams differently than we describe them: a test in live.rs checks those.
# The other calls left out would sign the tester out, or restart the server.
check() {
  echo "== $1"
  shift
  uvx schemathesis@4.36.4 --config-file scripts/schemathesis.toml run api/openapi.json --url "http://127.0.0.1:$port" --checks all \
    --exclude-path /v1/live --exclude-operation-id signOut --exclude-operation-id signOutMyDevice \
    --exclude-operation-id signOutDevice --exclude-operation-id restart "$@"
}
check "signed out"
check "a regular user" -H "Authorization: Bearer $regular"
check "an admin" -H "Authorization: Bearer $admin"
