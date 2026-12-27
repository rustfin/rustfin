#!/bin/sh
# Gets the pinned FFmpeg into target/ffmpeg/, for the tests. Does nothing when it is there. A month-end build,
# because those are kept for two years: docs/decisions/0003-ffmpeg.md.
# For the Docker image: scripts/ffmpeg.sh docker/dist/ffmpeg-arm64 aarch64
set -eu
cd "$(dirname "$0")/.."
target=${1:-target/ffmpeg} processor=${2:-$(uname -m)}

tag=autobuild-2026-11-30-12-45 commit=945159fc5b version=n8.1.3-1018-g945159fc5b
case $processor in
  x86_64) kind=linux64 sha256=3bd3f0fbc19de29dc1ab395ca8539cd4f202d6a95be6a7ff7a8e2ddb966f92da ;;
  aarch64) kind=linuxarm64 sha256=ecc3b94e08441bbb1d1ed4e1d27c6000d8f8e7069a74661db639b8228fce6fdd ;;
  *) echo "there is no build for $processor" >&2; exit 1 ;;
esac
name=ffmpeg-$version-$kind-gpl-8.1
# BtbN's: github.com/BtbN/FFmpeg-Builds leads here.
builds=https://github.com/FFmpeg-Builds/FFmpeg-Builds
[ "$(cat "$target/sha256" 2>/dev/null)" != "$sha256" ] || exit 0

mkdir -p "$(dirname "$target")"
folder=$(mktemp -d "$target-new.XXXXXX")
trap 'rm -rf "$folder"' EXIT
trap 'exit 1' INT TERM
curl -fsSL --retry 3 -o "$folder/archive" "$builds/releases/download/$tag/$name.tar.xz"
echo "$sha256  $folder/archive" | sha256sum -c --quiet
tar -xJf "$folder/archive" -C "$folder" --no-same-owner --strip-components=1 \
  "$name/LICENSE.txt" "$name/bin/ffmpeg" "$name/bin/ffprobe"
mv "$folder"/bin/* "$folder"
rm -r "$folder/archive" "$folder/bin"
# What the license asks for beside its text. Read from the program and not asked, because it can be for another
# processor.
configuration=$(grep -aom1 -- '--prefix=/ffbuild[ -~]*' "$folder/ffmpeg" | head -n 1)
[ -n "$configuration" ]
cat >"$folder/SOURCE.txt" <<TEXT
FFmpeg $version, under the GNU General Public License version 3: see LICENSE.txt.
Rustfin starts it as a separate program and changed nothing in it.

The source: https://github.com/FFmpeg/FFmpeg/tree/$commit
How it was built, with the source of all that is in it: $builds/tree/$tag
Configured with: $configuration
TEXT
echo "$sha256" >"$folder/sha256"
chmod 755 "$folder"
rm -rf "$target"
mv "$folder" "$target"
