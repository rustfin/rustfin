#!/usr/bin/env bash
# Makes the large made-up library for the baseline numbers: one tiny FFmpeg test clip, hard-linked
# under thousands of made-up movie and episode names (no extra disk space; each file is still a
# real, probe-able video). Usage: gen-big-library.sh <out-dir> [movies] [shows] [seasons] [episodes]
set -euo pipefail
out=${1:?usage: gen-big-library.sh <out-dir> [movies] [shows] [seasons] [episodes-per-season]}
movies=${2:-5000}
shows=${3:-40}
seasons=${4:-5}
eps=${5:-10}
mkdir -p "$out/movies" "$out/shows"
clip="$out/.clip.mkv"
ffmpeg -nostdin -loglevel error -y -f lavfi -i "testsrc2=size=320x240:rate=24:duration=2" \
  -f lavfi -i "sine=frequency=440:duration=2" -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
  -c:a aac -shortest "$clip"
for ((i = 1; i <= movies; i++)); do
  n=$(printf 'Baseline Movie %04d (%d)' "$i" $((1950 + i % 70)))
  mkdir -p "$out/movies/$n"
  ln -f "$clip" "$out/movies/$n/$n.mkv"
done
for ((s = 1; s <= shows; s++)); do
  show=$(printf 'Baseline Show %02d' "$s")
  for ((se = 1; se <= seasons; se++)); do
    d=$(printf '%s/shows/%s/Season %02d' "$out" "$show" "$se")
    mkdir -p "$d"
    for ((e = 1; e <= eps; e++)); do
      ln -f "$clip" "$(printf '%s/%s S%02dE%02d.mkv' "$d" "$show" "$se" "$e")"
    done
  done
done
echo "$movies movies, $((shows * seasons * eps)) episodes in $out"
