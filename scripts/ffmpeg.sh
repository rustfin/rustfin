#!/bin/sh
# Gets the FFmpeg that the tests use into target/ffmpeg/, for this machine's own kind of processor. Does nothing
# when it is there. A month-end build, because those are kept for two years: docs/decisions/0003-ffmpeg.md.
set -eu
cd "$(dirname "$0")/.."

tag=autobuild-2026-11-30-12-45 version=n8.1.3-1018-g945159fc5b
case $(uname -m) in
  x86_64) kind=linux64 sha256=3bd3f0fbc19de29dc1ab395ca8539cd4f202d6a95be6a7ff7a8e2ddb966f92da ;;
  aarch64) kind=linuxarm64 sha256=ecc3b94e08441bbb1d1ed4e1d27c6000d8f8e7069a74661db639b8228fce6fdd ;;
  *) echo "there is no build for $(uname -m)" >&2; exit 1 ;;
esac
name=ffmpeg-$version-$kind-gpl-8.1
[ "$(cat target/ffmpeg/sha256 2>/dev/null)" != "$sha256" ] || exit 0

mkdir -p target
folder=$(mktemp -d target/ffmpeg-new.XXXXXX)
trap 'rm -rf "$folder"' EXIT
trap 'exit 1' INT TERM
curl -fsSL --retry 3 -o "$folder/archive" \
  "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/$tag/$name.tar.xz"
echo "$sha256  $folder/archive" | sha256sum -c --quiet
tar -xJf "$folder/archive" -C "$folder" --no-same-owner --strip-components=1 \
  "$name/LICENSE.txt" "$name/bin/ffmpeg" "$name/bin/ffprobe"
mv "$folder"/bin/* "$folder"
rm -r "$folder/archive" "$folder/bin"
echo "$sha256" >"$folder/sha256"
chmod 755 "$folder"
rm -rf target/ffmpeg
mv "$folder" target/ffmpeg
