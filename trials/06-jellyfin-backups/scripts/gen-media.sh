#!/usr/bin/env bash
# Makes the small trial library: tiny FFmpeg test-pattern clips named like made-up movies and a
# made-up show. Nothing here is a real title. Usage: gen-media.sh <out-dir>
set -euo pipefail
out=${1:?usage: gen-media.sh <out-dir>}
mkdir -p "$out/movies" "$out/shows" "$out/kids"

# clip <file> <seconds> <audio-tracks> [extra ffmpeg args...]
clip() {
  local f=$1 secs=$2 tracks=$3; shift 3
  local inputs=(-f lavfi -i "testsrc2=size=320x240:rate=24:duration=$secs")
  local maps=(-map 0:v)
  local i
  for ((i = 1; i <= tracks; i++)); do
    inputs+=(-f lavfi -i "sine=frequency=$((300 * i)):duration=$secs")
    maps+=(-map "$i:a")
  done
  mkdir -p "$(dirname "$f")"
  ffmpeg -nostdin -loglevel error -y "${inputs[@]}" "$@" "${maps[@]}" \
    -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -b:a 64k -shortest "$f"
}

srt() {
  printf '1\n00:00:00,500 --> 00:00:01,500\nTest subtitle line one\n\n2\n00:00:02,000 --> 00:00:03,000\nTest subtitle line two\n' >"$1"
}

m="$out/movies"
clip "$m/Test Movie One (2001)/Test Movie One (2001).mkv" 2 1
# Two audio tracks plus one embedded subtitle track (so Jellyfin has something to extract).
sub=$(mktemp --suffix=.srt)
srt "$sub"
f="$m/Test Movie Two (2002)/Test Movie Two (2002).mkv"
mkdir -p "$(dirname "$f")"
ffmpeg -nostdin -loglevel error -y -f lavfi -i "testsrc2=size=320x240:rate=24:duration=3" \
  -f lavfi -i "sine=frequency=300:duration=3" -f lavfi -i "sine=frequency=600:duration=3" -i "$sub" \
  -map 0:v -map 1:a -map 2:a -map 3:s -metadata:s:a:0 language=eng -metadata:s:a:1 language=spa \
  -metadata:s:s:0 language=eng -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -c:s srt \
  -shortest "$f"
rm -f "$sub"
clip "$m/Test Movie Three (2003)/Test Movie Three (2003).mkv" 3 1
srt "$m/Test Movie Three (2003)/Test Movie Three (2003).en.srt"
srt "$m/Test Movie Three (2003)/Test Movie Three (2003).es.srt"

# Chapters named Intro / Main / Credits, from an FFmetadata file.
meta=$(mktemp)
cat >"$meta" <<'EOF'
;FFMETADATA1
[CHAPTER]
TIMEBASE=1/1000
START=0
END=1000
title=Intro
[CHAPTER]
TIMEBASE=1/1000
START=1000
END=4000
title=Main
[CHAPTER]
TIMEBASE=1/1000
START=4000
END=5000
title=Credits
EOF
f="$m/Test Movie Four (2004)/Test Movie Four (2004).mkv"
mkdir -p "$(dirname "$f")"
ffmpeg -nostdin -loglevel error -y -f lavfi -i "testsrc2=size=320x240:rate=24:duration=5" \
  -f lavfi -i "sine=frequency=440:duration=5" -i "$meta" -map 0:v -map 1:a -map_metadata 2 \
  -map_chapters 2 -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -shortest "$f"
rm -f "$meta"

clip "$m/Test Movie Five (2005)/Test Movie Five (2005).mp4" 4 2
srt "$m/Test Movie Five (2005)/Test Movie Five (2005).srt"

for e in 01 02 03; do
  clip "$out/shows/Test Show/Season 01/Test Show S01E$e.mkv" 2 1
done
clip "$out/shows/Test Show/Season 02/Test Show S02E01.mkv" 2 1

clip "$out/kids/Test Cartoon (2010)/Test Cartoon (2010).mkv" 2 1
clip "$out/kids/Test Cartoon Two (2011)/Test Cartoon Two (2011).mkv" 2 1
echo "media written to $out"
