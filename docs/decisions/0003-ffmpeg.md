# 0003: FFmpeg

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

Rustfin uses FFmpeg to inspect and convert video. We have to choose between shipping our own FFmpeg and using the one already on the system, and say how we meet its license and keep it updated. Upstream FFmpeg is at 9.1 (released 2026-11-20). Debian 13 ships 7.1.5 and Ubuntu 24.04 ships 6.1.1.

## Decision

**Docker image.** Ship a pinned GPL build from BtbN's FFmpeg-Builds, for linux64 and linuxarm64. BtbN moved it to https://github.com/FFmpeg-Builds/FFmpeg-Builds: the old address leads there.
- Pin to a month-end build of the n8.1 or n9.1 branch, by tag and SHA-256. BtbN keeps each month's last build for two years but daily builds for only 14 days.
- Mirror the matching FFmpeg source and build recipe in our own GitHub release, so the GPL source offer never depends on BtbN. Not done yet: it has to be, and `SOURCE.txt` in the image has to name it, before the image is made public. Until then `edge` stays private.
- The image carries the GPL text, the exact configure line and a note linking to the mirrored source.
- The base image must have glibc 2.28 or newer, BtbN's stated minimum for both targets. Debian 12 and 13 qualify. Alpine (musl) does not.
- The image runs the same start-up encoder check as the Linux program below, since its FFmpeg has VAAPI, QSV and NVENC built in whatever card the machine has.

**Linux program (not Docker).** Use the system FFmpeg, minimum version 7.1.
- At start, Rustfin runs `ffmpeg -version` and `-filters` to check the version and tone mapping. These only list what was built in, not what the machine can run, so each hardware encoder (VAAPI, QSV, NVENC) is checked with a one-frame `testsrc2` test encode. Anything missing or failing is switched off with a clear message instead of failing mid-playback. The test encodes share their commands with the published hardware check in [0006](0006-test-hardware.md).
- One setting, `FFMPEG_PATH`, points at the FFmpeg to use.

**Never `--enable-nonfree`.** CI fails if the shipped `ffmpeg -version` shows it.

**FFmpeg stays a separate program.** Rustfin starts `ffmpeg` and `ffprobe` with command-line arguments and reads their output. It never links FFmpeg's libraries.

**No dependency on jellyfin-ffmpeg.**

**Updates.** A monthly job opens a pull request that moves the pin to the newest month-end build, and someone watches FFmpeg's security releases and bumps sooner when a fix lands. A person reviews each bump and the playback tests run before it merges.

## Why

- BtbN is the maintained build with VAAPI, QSV and NVENC on x86-64 and an arm64 build. On arm64 it has no VAAPI or QSV. Its published builds are master, n8.1 and n9.1 only, in gpl and lgpl variants. Nonfree is build-it-yourself only.
- The GPL FAQ says programs that talk through pipes, sockets and command-line arguments are normally separate programs, and that shipping separate programs together is an "aggregate", which the GPL allows. So a GPL FFmpeg and the AGPL server can share one image without either license reaching the other. This is not legal advice.
- Minimum 7.1 is what Debian 13 ships. Debian's build includes zimg (software tone mapping), OpenCL and VAAPI, has QSV on amd64, and detects NVENC.
- NVENC does not need nonfree. FFmpeg's nonfree list is now `cuda_nvcc`, `cuda_sdk`, `decklink`, `libfdk_aac`, `libfdk_xhe_aac` and `libmpeghdec`. (`libnpp` was removed from FFmpeg.)
- jellyfin-ffmpeg is GPL and current, so using it would be allowed. Not depending on it is a judgment call: Rustfin is an independent project, and its value lies in patches that our clean-room rule stops us from reading, so we could not audit or fix it. Owners can still point `FFMPEG_PATH` at any build they like.

## Consequences

- The Docker image is the tested path for hardware conversion. The Linux program supports what the system FFmpeg offers, and says what is missing.
- Ubuntu 24.04 (6.1.1) is below the minimum. Owners there use the Docker image or install a newer FFmpeg.
- Each image release carries a source mirror for its FFmpeg, kept as long as that image tag is offered.
- A docs page will cover what we ship, how to use your own, the minimum version and what each graphics card needs.
- The README and the About page credit FFmpeg and link to its license and source.

## Sources

- FFmpeg license and checklist: https://ffmpeg.org/legal.html
- FFmpeg releases: https://ffmpeg.org/download.html
- FFmpeg security fixes: https://ffmpeg.org/security.html
- FFmpeg nonfree list: https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/configure
- BtbN builds, retention and glibc minimum: https://github.com/FFmpeg-Builds/FFmpeg-Builds (before: https://github.com/BtbN/FFmpeg-Builds) and https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/latest
- GPL FAQ, aggregates and separate programs: https://www.gnu.org/licenses/gpl-faq.html#MereAggregation
- Debian FFmpeg build settings: https://sources.debian.org/data/main/f/ffmpeg/7:7.1.5-0+deb13u1/debian/rules
- Ubuntu 24.04 FFmpeg: https://packages.ubuntu.com/noble/ffmpeg
