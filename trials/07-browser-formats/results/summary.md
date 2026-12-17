## Every clip by every route

`*` marks the route the device test picked. CPU is the whole browser, in percent of one core, over the run.

| Browser | Clip | Route | Played | Video | Audio | First frame | Dropped / shown | CPU | JS + WASM downloaded | Error |
|---|---|---|---|---|---|---|---|---|---|---|
| chromium 160.0.8195.19 | mkv-h264-dts.mkv | native | yes | yes | no | 31 ms | 1 / 305 | 14% | 657 KB |  |
| chromium 160.0.8195.19 | mkv-h264-dts.mkv | remux * | yes | yes | yes | 233 ms | 0 / 306 | 18% | 2793 KB |  |
| chromium 160.0.8195.19 | mkv-h264-dts.mkv | webcodecs | yes | yes | yes | 349 ms | 0 / 301 | 25% | 2793 KB |  |
| chromium 160.0.8195.19 | mkv-h264-dts.mkv | libmedia | yes | yes | yes | 246 ms | 3 / 307 | 30% | 4088 KB |  |
| chromium 160.0.8195.19 | mkv-hevc10-hdr10-ac3.mkv | native | no | no | no | - | 0 / 0 | - | 657 KB | MediaError 4: PipelineStatus::DEMUXER_ERROR_NO_SUPPORTED_STREAMS: FFmp |
| chromium 160.0.8195.19 | mkv-hevc10-hdr10-ac3.mkv | remux | no | no | no | - | - / - | - | 2207 KB | Error: MSE rejects video/mp4; codecs="hev1.2.4.L120.90, opus" |
| chromium 160.0.8195.19 | mkv-hevc10-hdr10-ac3.mkv | webcodecs | no | no | no | - | - / - | - | 2207 KB | Error: cannot decode video hevc |
| chromium 160.0.8195.19 | mkv-hevc10-hdr10-ac3.mkv | libmedia | yes | yes | yes | 348 ms | 2 / 243 | 116% | 3334 KB |  |
| chromium 160.0.8195.19 | mkv-av1-opus.mkv | native * | yes | yes | yes | 31 ms | 0 / 305 | 24% | 657 KB |  |
| chromium 160.0.8195.19 | mkv-av1-opus.mkv | remux | yes | yes | yes | 81 ms | 0 / 306 | 21% | 657 KB |  |
| chromium 160.0.8195.19 | mkv-av1-opus.mkv | webcodecs | yes | yes | yes | 334 ms | 0 / 300 | 44% | 657 KB |  |
| chromium 160.0.8195.19 | mkv-av1-opus.mkv | libmedia | yes | yes | yes | 258 ms | 3 / 306 | 51% | 3182 KB |  |
| chromium 160.0.8195.19 | mp4-h264-aac.mp4 | native * | yes | yes | yes | 31 ms | 0 / 305 | 14% | 657 KB |  |
| chromium 160.0.8195.19 | mp4-h264-aac.mp4 | remux | yes | yes | yes | 65 ms | 0 / 306 | 14% | 657 KB |  |
| chromium 160.0.8195.19 | mp4-h264-aac.mp4 | webcodecs | yes | yes | yes | 332 ms | 0 / 301 | 22% | 657 KB |  |
| chromium 160.0.8195.19 | mp4-h264-aac.mp4 | libmedia | yes | yes | yes | 249 ms | 2 / 307 | 28% | 4020 KB |  |
| firefox 162.0 | mkv-h264-dts.mkv | native | yes | yes | no | 28 ms | 0 / 301 | 17% | 657 KB |  |
| firefox 162.0 | mkv-h264-dts.mkv | remux * | yes | yes | yes | 332 ms | 0 / 301 | 23% | 2793 KB |  |
| firefox 162.0 | mkv-h264-dts.mkv | webcodecs | no | no | no | - | - / - | - | 2793 KB | Error: AudioContext stuck in "suspended" (no audio output?) |
| firefox 162.0 | mkv-h264-dts.mkv | libmedia | no | no | no | - | - / - | - | 3889 KB | Error: no result after 30 s |
| firefox 162.0 | mkv-hevc10-hdr10-ac3.mkv | native | yes | yes | no | 45 ms | 0 / 241 | 22% | 657 KB |  |
| firefox 162.0 | mkv-hevc10-hdr10-ac3.mkv | remux * | yes | yes | yes | 224 ms | 0 / 241 | 28% | 2207 KB |  |
| firefox 162.0 | mkv-hevc10-hdr10-ac3.mkv | webcodecs | no | no | no | - | - / - | - | 2207 KB | Error: cannot decode video hevc |
| firefox 162.0 | mkv-hevc10-hdr10-ac3.mkv | libmedia | no | no | no | - | - / - | - | 3134 KB | Error: no result after 30 s |
| firefox 162.0 | mkv-av1-opus.mkv | native * | yes | yes | yes | 28 ms | 0 / 301 | 25% | 657 KB |  |
| firefox 162.0 | mkv-av1-opus.mkv | remux | yes | yes | yes | 83 ms | 0 / 301 | 26% | 657 KB |  |
| firefox 162.0 | mkv-av1-opus.mkv | webcodecs | no | no | no | - | - / - | - | 657 KB | Error: AudioContext stuck in "suspended" (no audio output?) |
| firefox 162.0 | mkv-av1-opus.mkv | libmedia | no | no | no | - | - / - | - | 2982 KB | Error: no result after 30 s |
| firefox 162.0 | mp4-h264-aac.mp4 | native * | yes | yes | yes | 26 ms | 0 / 301 | 17% | 657 KB |  |
| firefox 162.0 | mp4-h264-aac.mp4 | remux | yes | yes | yes | 90 ms | 0 / 301 | 19% | 657 KB |  |
| firefox 162.0 | mp4-h264-aac.mp4 | webcodecs | no | no | no | - | - / - | - | 657 KB | Error: AudioContext stuck in "suspended" (no audio output?) |
| firefox 162.0 | mp4-h264-aac.mp4 | libmedia | yes | yes | no | - | 0 / 341 | 24% | 3821 KB |  |
| webkit 27.2 | mkv-h264-dts.mkv | native | no | yes | yes | 183 ms | 0 / 3 | - | 657 KB |  |
| webkit 27.2 | mkv-h264-dts.mkv | remux | no | no | no | - | - / - | - | 2793 KB | Error: no result after 30 s |
| webkit 27.2 | mkv-h264-dts.mkv | webcodecs * | yes | yes | yes | 415 ms | 0 / 301 | 219% | 2793 KB |  |
| webkit 27.2 | mkv-h264-dts.mkv | libmedia | yes | yes | yes | 531 ms | 10 / 303 | 63% | 4088 KB |  |
| webkit 27.2 | mkv-hevc10-hdr10-ac3.mkv | native | no | yes | yes | 207 ms | 0 / 3 | - | 657 KB |  |
| webkit 27.2 | mkv-hevc10-hdr10-ac3.mkv | remux * | yes | yes | yes | 221 ms | 1 / 237 | 86% | 2207 KB |  |
| webkit 27.2 | mkv-hevc10-hdr10-ac3.mkv | webcodecs | yes | yes | yes | 415 ms | 0 / 241 | 377% | 2207 KB |  |
| webkit 27.2 | mkv-hevc10-hdr10-ac3.mkv | libmedia | yes | yes | no | - | 0 / 272 | 33% | 3134 KB |  |
| webkit 27.2 | mkv-av1-opus.mkv | native * | yes | yes | yes | 187 ms | 0 / 301 | 78% | 657 KB |  |
| webkit 27.2 | mkv-av1-opus.mkv | remux | yes | yes | yes | 206 ms | 1 / 301 | 75% | 657 KB |  |
| webkit 27.2 | mkv-av1-opus.mkv | webcodecs | yes | yes | yes | 381 ms | 0 / 301 | 430% | 657 KB |  |
| webkit 27.2 | mkv-av1-opus.mkv | libmedia | yes | yes | yes | 543 ms | 12 / 306 | 75% | 3182 KB |  |
| webkit 27.2 | mp4-h264-aac.mp4 | native | yes | yes | yes | 175 ms | 0 / 301 | 62% | 657 KB |  |
| webkit 27.2 | mp4-h264-aac.mp4 | remux * | yes | yes | yes | 209 ms | 1 / 299 | 60% | 657 KB |  |
| webkit 27.2 | mp4-h264-aac.mp4 | webcodecs | yes | yes | yes | 411 ms | 0 / 301 | 215% | 657 KB |  |
| webkit 27.2 | mp4-h264-aac.mp4 | libmedia | yes | yes | yes | 532 ms | 8 / 303 | 58% | 4020 KB |  |

## Device test

| Browser | Took | Clip | Picked route | Why | Picked route really played (with sound) | Best route that played |
|---|---|---|---|---|---|---|
| chromium | 28.982 s | mkv-h264-dts.mkv | remux | video copied into MP4 for the browser's decoder | yes | remux |
| chromium | 28.982 s | mkv-hevc10-hdr10-ac3.mkv | server | no browser route passed the device test | n/a | libmedia |
| chromium | 28.982 s | mkv-av1-opus.mkv | native | browser plays the file as is | yes | native |
| chromium | 28.982 s | mp4-h264-aac.mp4 | native | browser plays the file as is | yes | native |
| firefox | 50.271 s | mkv-h264-dts.mkv | remux | video copied into MP4 for the browser's decoder | yes | remux |
| firefox | 50.271 s | mkv-hevc10-hdr10-ac3.mkv | remux | video copied into MP4 for the browser's decoder | yes | remux |
| firefox | 50.271 s | mkv-av1-opus.mkv | native | browser plays the file as is | yes | native |
| firefox | 50.271 s | mp4-h264-aac.mp4 | native | browser plays the file as is | yes | native |
| webkit | 92.973 s | mkv-h264-dts.mkv | webcodecs | decoded in page | yes | webcodecs |
| webkit | 92.973 s | mkv-hevc10-hdr10-ac3.mkv | remux | video copied into MP4 for the browser's decoder | yes | remux |
| webkit | 92.973 s | mkv-av1-opus.mkv | native | browser plays the file as is | yes | native |
| webkit | 92.973 s | mp4-h264-aac.mp4 | remux | video copied into MP4 for the browser's decoder | yes | native |

## Where the browser's own answers were wrong

**chromium** (0)


**firefox** (3)

- clips/probe/a-aac.mp4 webcodecs: API said yes, really failed
- clips/probe/a-opus.webm webcodecs: API said yes, really failed
- clips/probe/a-opus.mkv webcodecs: API said yes, really failed

**webkit** (5)

- clips/probe/a-aac.mp4 native: API said yes, really failed
- clips/probe/a-opus.mkv native: API said no, really played
- clips/probe/a-ac3.mp4 native: API said yes, really failed
- clips/probe/a-eac3.mp4 native: API said yes, really failed
- clips/probe/a-dts.mp4 native: API said no, really played

