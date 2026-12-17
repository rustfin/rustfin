#!/usr/bin/env bash
# Downloads the libmedia WASM decoders this trial needs (pinned to the npm version) into vendor/,
# so the comparison runs without a CDN and the download sizes can be measured.
set -euo pipefail
cd "$(dirname "$0")"
VER=1.4.0
BASE="https://cdn.jsdelivr.net/gh/zhaohappy/libmedia@$VER/dist"
OUT=vendor/libmedia/dist
for dir_name in decode/h264 decode/hevc decode/av1 decode/aac decode/opus decode/ac3 decode/eac3 decode/dca resample/resample stretchpitch/stretchpitch; do
  mkdir -p "$OUT/$(dirname "$dir_name")"
  for v in "" -simd -atomic -64; do
    f="$OUT/$dir_name$v.wasm"
    [ -s "$f" ] || curl -sSfL -o "$f" "$BASE/$dir_name$v.wasm"
  done
done
du -sh "$OUT"
