#!/usr/bin/env bash
# Asks a throwaway Jellyfin (10.11 or later) for two backups through its API: one with every
# optional part ticked, one with only the database. They land in <config>/data/backups.
# Usage: make-backups.sh <base-url>
set -euo pipefail
base=${1:?base url}
client='MediaBrowser Client="rustfin-trial", Device="backup", DeviceId="rustfin-trial-backup", Version="0.0.1"'
token=$(curl -fs -X POST "$base/Users/AuthenticateByName" -H 'Content-Type: application/json' \
  -H "Authorization: $client" -d '{"Username":"trial-admin","Pw":"admin-pass-1"}' | jq -r .AccessToken)
auth="Authorization: $client, Token=\"$token\""
for opts in '{"Database":true,"Metadata":true,"Subtitles":true,"Trickplay":true}' \
  '{"Database":true,"Metadata":false,"Subtitles":false,"Trickplay":false}'; do
  curl -fs -X POST "$base/Backup/Create" -H "$auth" -H 'Content-Type: application/json' -d "$opts" | jq -c .
  # The archive name has one-second resolution; a second backup in the same second overwrites the first.
  sleep 2
done
