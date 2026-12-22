#!/bin/sh
# Starts the program on a temporary folder and any free port, for the tests in this folder.
set -eu
cd "$(dirname "$0")/../.."
program=target/debug/rustfin
[ -x "$program" ] || { echo "build the server first: cargo build" >&2; exit 1; }
[ -f web/build/index.html ] || { echo "build the web app first: bun run build" >&2; exit 1; }

folder=$(mktemp -d)
server=
trap 'kill $server 2>/dev/null || true; wait; rm -rf "$folder"' EXIT
trap 'exit 1' INT TERM

export RUSTFIN_HTTP__ADDRESS=127.0.0.1 RUSTFIN_HTTP__PORT=0
export RUSTFIN_FOLDERS__CONFIG="$folder/config" RUSTFIN_FOLDERS__CACHE="$folder/cache"
export RUSTFIN_FOLDERS__TRANSCODE="$folder/transcode"
"$program" &
server=$!
wait "$server"
