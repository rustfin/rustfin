#!/bin/sh
# Starts the server on a temporary folder and looks for answers that api/openapi.json doesn't mention.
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

# Schemathesis reads event streams differently than we describe them: a test in live.rs checks those.
uvx schemathesis@4.36.4 run api/openapi.json --url "http://127.0.0.1:$port" --checks all --exclude-path /v1/live
