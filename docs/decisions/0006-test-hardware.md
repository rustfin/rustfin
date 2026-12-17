# 0006: Test hardware

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

Playback, casting and page speed can only be proven on real devices. This record lists what the project tests on before the public beta, and which plan checks each device covers.

## Decision

| Device | Covers |
|---|---|
| AMD graphics, through VAAPI | Hardware conversion and tone mapping (stage 3), the 6-stream VAAPI target in [0007](0007-target-numbers.md) |
| An iPhone, in Safari | Trial 1 (playback and seeking), trial 2 (HTTPS at home), trial 3 (styled subtitles), trial 4 (AirPlay sender), trial 8 (outside access off the home network), the phone layout |
| A Mac, in Safari and Chrome | Trials 1, 3 and 7 on a computer. Also the AirPlay receiver for trial 4, through macOS AirPlay Receiver |
| A TV's built-in browser | The TV layout and arrow-key focus ([0005](0005-web-framework.md)), and whether an older build target is needed |
| A Chromecast with Google TV (4K), borrowed for device sessions | Trials 1, 2, 3 and 4 on Chromecast, and the test Chromecast receiver |
| Desktop Chrome, Firefox and Edge | The web app in every desktop browser, and the Playwright test runs |
| Chrome throttled to mid-range-phone CPU speed | Trial 7 (MKV, DTS audio and HDR in the browser), until a real phone joins |
| A real mid-range Android phone | Stage 4b: the page-speed targets in [0007](0007-target-numbers.md) and trial 7 rechecked on a real phone |
| The 16-thread x86-64 reference machine with 30 GiB | Every server target in [0007](0007-target-numbers.md): memory, scan, many users, CPU-only conversion, several streams |

## Untested until someone runs the check

- **Intel QSV and NVIDIA NVENC.** AMD is the only graphics brand on hand. Both stay marked "untested" until someone with the hardware runs the published hardware check and reports the result.
- **Apple TV.** The Mac's AirPlay Receiver stands in for an AirPlay TV.

## Why

- These are the devices the project can reach. Each plan check has at least one real device, except QSV and NVENC, which are named as gaps rather than claimed.
- A throttled Chrome is quick to rerun for trial 7, and the real phone in stage 4b catches what throttling misses.

## Consequences

- The release notes and docs mark QSV and NVENC as untested until a report comes in.
- A published hardware check (a script that runs FFmpeg test patterns through each hardware encoder) is needed so others can report results.
- The Chromecast is borrowed, so Chromecast checks happen in planned sessions, batched together.

## Sources

- Stage 0 spec and trial list: https://github.com/rustfin/rustfin/issues/1
- macOS AirPlay Receiver: https://support.apple.com/guide/mac-help/stream-video-and-audio-with-airplay-mchld7e543a0/mac
- Chrome CPU throttling: https://developer.chrome.com/docs/devtools/performance/reference#cpu-throttle
