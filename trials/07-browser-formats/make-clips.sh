#!/usr/bin/env bash
# Makes the trial's test clips from FFmpeg test patterns (no real media).
# Output: clips/ (four 12 s playback clips) and clips/probe/ (1 s device-test probes).
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p clips/probe

FF=(ffmpeg -hide_banner -loglevel error -y)
DUR=12
# Big timecode in the middle plus a label, so a screenshot shows the frame time.
label() {
  echo "drawtext=font=DejaVu Sans Mono:text='$1':fontsize=40:fontcolor=white:box=1:boxcolor=black@0.6:x=40:y=40,drawtext=font=DejaVu Sans Mono:timecode='00\:00\:00\:00':rate=$2:fontsize=96:fontcolor=white:box=1:boxcolor=black@0.6:x=(w-tw)/2:y=(h-th)/2"
}
# 440 Hz tone with a 1 s beep, so audio drift against the timecode is audible.
TONE="sine=frequency=440:beep_factor=4:sample_rate=48000:duration=$DUR"
SURROUND="$TONE,pan=5.1(side)|FL=c0|FR=c0|FC=c0|LFE=c0|SL=c0|SR=c0"

# 1. MKV, H.264 video + DTS 5.1 audio. FFmpeg's DTS encoder is marked experimental, hence -strict -2.
"${FF[@]}" -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=$DUR,$(label 'MKV H.264 + DTS 5.1' 30)" \
  -f lavfi -i "$SURROUND" \
  -c:v libx264 -preset veryfast -profile:v high -pix_fmt yuv420p -g 60 \
  -c:a dca -strict -2 -b:a 768k \
  clips/mkv-h264-dts.mkv

# 2. MKV, HEVC Main10 HDR10 (PQ, BT.2020, mastering display + light level metadata) + AC-3 5.1.
# zscale maps the SDR pattern into PQ with SDR white at 203 nits, so it looks right on an HDR screen.
"${FF[@]}" -f lavfi -i "testsrc2=size=1920x1080:rate=24:duration=$DUR,$(label 'MKV HEVC Main10 HDR10 + AC-3 5.1' 24),zscale=transferin=709:primariesin=709:matrixin=709:transfer=smpte2084:primaries=2020:matrix=2020_ncl:npl=203,format=yuv420p10le" \
  -f lavfi -i "$SURROUND" \
  -c:v libx265 -preset fast -profile:v main10 -tag:v hvc1 \
  -x265-params "log-level=error:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400:keyint=48" \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc \
  -c:a ac3 -b:a 448k \
  clips/mkv-hevc10-hdr10-ac3.mkv

# 3. MKV, AV1 + Opus stereo.
"${FF[@]}" -f lavfi -i "testsrc2=size=1920x1080:rate=30:duration=$DUR,$(label 'MKV AV1 + Opus' 30)" \
  -f lavfi -i "$TONE" \
  -c:v libsvtav1 -preset 10 -g 60 -pix_fmt yuv420p \
  -c:a libopus -b:a 128k -ac 2 \
  clips/mkv-av1-opus.mkv

# 4. Control: MP4, H.264 + AAC, which every browser plays.
"${FF[@]}" -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=$DUR,$(label 'MP4 H.264 + AAC (control)' 30)" \
  -f lavfi -i "$TONE" \
  -c:v libx264 -preset veryfast -profile:v high -pix_fmt yuv420p -g 60 \
  -c:a aac -b:a 128k -ac 2 -movflags +faststart \
  clips/mp4-h264-aac.mp4

# Device-test probes: 1 s. Video probes have no audio, so a browser that drops an unsupported
# track can't pass one by playing the other. Audio probes carry a 1280x720 H.264 (VP9 in WebM)
# picture: one browser in this trial played DTS and AC-3 alone, and next to 160x90 video, but
# stalled on MKV with 720p video plus the same audio. Surround codecs are 5.1, like real files.
PV="testsrc2=size=640x360:rate=30:duration=1"
PA="sine=frequency=440:sample_rate=48000:duration=1"
PA51="$PA,pan=5.1(side)|FL=c0|FR=c0|FC=c0|LFE=c0|SL=c0|SR=c0"
CARRIER=(-f lavfi -i "testsrc2=size=1280x720:rate=30:duration=1")
H264=(-c:v libx264 -pix_fmt yuv420p)
P=clips/probe
"${FF[@]}" -f lavfi -i "$PV" -c:v libx264 -pix_fmt yuv420p -movflags +faststart $P/v-h264.mp4
"${FF[@]}" -f lavfi -i "$PV" -c:v libx264 -pix_fmt yuv420p $P/v-h264.mkv
"${FF[@]}" -f lavfi -i "$PV" -c:v libx265 -tag:v hvc1 -pix_fmt yuv420p -x265-params log-level=error -movflags +faststart $P/v-hevc8.mp4
"${FF[@]}" -f lavfi -i "$PV,zscale=transferin=709:primariesin=709:matrixin=709:transfer=smpte2084:primaries=2020:matrix=2020_ncl:npl=203,format=yuv420p10le" \
  -c:v libx265 -tag:v hvc1 -profile:v main10 -x265-params "log-level=error:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc" \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -movflags +faststart $P/v-hevc10-hdr.mp4
"${FF[@]}" -f lavfi -i "$PV,zscale=transferin=709:primariesin=709:matrixin=709:transfer=smpte2084:primaries=2020:matrix=2020_ncl:npl=203,format=yuv420p10le" \
  -c:v libx265 -profile:v main10 -x265-params "log-level=error:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc" \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc $P/v-hevc10-hdr.mkv
"${FF[@]}" -f lavfi -i "$PV" -c:v libsvtav1 -preset 12 -pix_fmt yuv420p -movflags +faststart $P/v-av1.mp4
"${FF[@]}" -f lavfi -i "$PV" -c:v libsvtav1 -preset 12 -pix_fmt yuv420p $P/v-av1.mkv
"${FF[@]}" -f lavfi -i "$PV" -c:v libvpx-vp9 -deadline realtime -cpu-used 8 $P/v-vp9.webm
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA" "${H264[@]}" -c:a aac -b:a 96k -movflags +faststart $P/a-aac.mp4
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA" -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -c:a libopus -b:a 64k $P/a-opus.webm
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA" "${H264[@]}" -c:a libopus -b:a 64k $P/a-opus.mkv
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA51" "${H264[@]}" -c:a ac3 -b:a 448k -movflags +faststart $P/a-ac3.mp4
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA51" "${H264[@]}" -c:a ac3 -b:a 448k $P/a-ac3.mkv
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA51" "${H264[@]}" -c:a eac3 -b:a 448k -movflags +faststart $P/a-eac3.mp4
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA51" "${H264[@]}" -c:a dca -strict -2 -b:a 768k -movflags +faststart $P/a-dts.mp4
"${FF[@]}" "${CARRIER[@]}" -f lavfi -i "$PA51" "${H264[@]}" -c:a dca -strict -2 -b:a 768k $P/a-dts.mkv

ls -l clips clips/probe
