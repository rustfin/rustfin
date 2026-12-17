#!/usr/bin/env bash
# Measures the CPU cost of converting each test file to HLS, and of burning in the styled subtitles.
# Uses the same FFmpeg settings as the server. Run after the server has made media/ and bun build.ts.
set -euo pipefail
cd "$(dirname "$0")"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
dur=$(ffprobe -v error -show_entries format=duration -of default=nw=1:nk=1 media/h264.mp4)
TIMEFORMAT='%R %U %S'

run() { # name input [extra video filter args...]
  local name=$1 input=$2; shift 2
  local t
  t=$( { time ffmpeg -hide_banner -loglevel error -nostdin -y -i "$input" -map 0:v:0 -map 0:a:0 "$@" \
      -c:v libx264 -preset veryfast -crf 23 -pix_fmt yuv420p -profile:v high -level 4.0 \
      -force_key_frames 'expr:gte(t,n_forced*4)' -c:a aac -b:a 128k -ac 2 \
      -f hls -hls_time 4 -hls_list_size 0 -hls_segment_filename "$out/${name}_%d.ts" "$out/$name.m3u8" ; } 2>&1 )
  read -r wall user sys <<<"$t"
  awk -v n="$name" -v w="$wall" -v u="$user" -v s="$sys" -v d="$dur" 'BEGIN {
    cpu = u + s
    printf "%-22s wall %6.1fs  speed %5.1fx real time  CPU %6.1fs  = %5.1f CPU-s per minute of video  (%.2f cores busy)\n", n, w, d / w, cpu, cpu / d * 60, cpu / w }'
}

echo "video length ${dur}s, $(nproc) threads"
run h264-to-hls media/h264.mp4
run hevc10-to-hls media/hevc10.mp4
run ac3-to-hls media/ac3.mkv
run h264-burn-in media/h264.mp4 -vf "ass=filename=subs/styled.ass:fontsdir=web/lib/fonts"
# Audio only, video copied: the cheap path when only the AC-3 track is a problem.
t=$( { time ffmpeg -hide_banner -loglevel error -nostdin -y -i media/ac3.mkv -map 0:v:0 -map 0:a:0 -c:v copy \
    -c:a aac -b:a 128k -ac 2 -f hls -hls_time 4 -hls_list_size 0 -hls_segment_filename "$out/copy_%d.ts" "$out/copy.m3u8" ; } 2>&1 )
read -r wall user sys <<<"$t"
awk -v w="$wall" -v u="$user" -v s="$sys" -v d="$dur" 'BEGIN { printf "%-22s wall %6.1fs  speed %5.1fx real time  CPU %6.1fs  = %5.1f CPU-s per minute of video\n", "ac3-audio-only", w, d / w, u + s, (u + s) / d * 60 }'
