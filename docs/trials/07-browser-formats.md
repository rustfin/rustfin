# Trial 7: playing more in the browser

Status: automated half done on 2026-12-17. The device session (phone, iPhone, computer) is **waiting for device session**.

Spec: [#1](https://github.com/rustfin/rustfin/issues/1), trial 7. The goal: a player that handles MKV, DTS audio and HDR color itself on a mid-range phone and a computer, and a device test whose results match what really plays. The fallback if it fails: browser-side formats move to after the beta, and the server converts.

The test bench is in [`trials/07-browser-formats/`](../../trials/07-browser-formats/). Raw results are in [`trials/07-browser-formats/results/`](../../trials/07-browser-formats/results/), with every run in [`summary.md`](../../trials/07-browser-formats/results/summary.md).

## Short answer

It looks viable on a computer, and the phone question is still open.

- **MKV with H.264 and DTS** played with sound in all three browser engines once the page helped. Chromium played the file by itself but with no sound at all, and said nothing about it. That silent failure is the main reason a device test is needed.
- **MKV with AV1 and Opus** played as is in all three engines.
- **HEVC 10-bit HDR with AC-3** played in Firefox and WebKit, by rewriting the file in the page. Headless Chromium has no HEVC decoder on this kind of machine (no graphics card access), so the device test sent it to the server, which is the right answer.
- **HDR on a normal screen** came out washed out (gray, low contrast) everywhere the browser drew it. Only libmedia's own renderer converted it properly. This needs the device session: phones and Macs convert HDR themselves, and headless Linux browsers don't.
- **The device test matched reality** for every clip in the final run: each route it picked really played, with sound. Getting there took three fixes to the test itself, described below. Each fix is a lesson for the real version.

Recommendation: build on **Mediabunny** (MPL-2.0). Play the file as is when the browser can; otherwise rewrite MKV into MP4 in the page and let the browser's own decoder play it, turning DTS and AC-3 into AAC or Opus on the way; as a last step, decode in the page. When nothing passes, the server converts. Keep libmedia in mind for one job only: showing HDR properly on a normal screen.

## What was tested

### Libraries looked at

Checked on 2026-12-16. Stars and last activity come from the GitHub API; versions and sizes from npm.

| Library | What it does | License | Works with AGPL-3.0? | Latest | Activity | Size |
|---|---|---|---|---|---|---|
| [Mediabunny](https://mediabunny.dev) ([code](https://github.com/Vanilagy/mediabunny)) | Reads MKV, WebM, MP4, MPEG-TS and HLS. Writes MP4, including the fragmented kind that Media Source Extensions (MSE) takes. Decodes with the browser's WebCodecs. | MPL-2.0 | Yes (MPL-2.0 allows combining with GPL-family licenses) | 1.66.8, 2026-12-15 | 7,658 stars, last commit 2026-12-16 | 671 KB minified, 173 KB gzipped |
| [@mediabunny/ac3](https://www.npmjs.com/package/@mediabunny/ac3), [@mediabunny/dts](https://www.npmjs.com/package/@mediabunny/dts), [@mediabunny/truehd](https://www.npmjs.com/package/@mediabunny/truehd) | AC-3/E-AC-3, DTS and TrueHD decoders, built from FFmpeg into WebAssembly (WASM), run in a worker ([codec list](https://mediabunny.dev/guide/supported-formats-and-codecs)) | MPL-2.0, FFmpeg parts LGPL-2.1-or-later | Yes | 1.66.8, 2026-12-15 | Same project | AC-3: 1.59 MB, 325 KB gzipped. DTS: 2.19 MB, 452 KB gzipped |
| [libmedia](https://github.com/zhaohappy/libmedia) (AVPlayer) | A complete player: MKV and many other formats, MSE, WebCodecs, FFmpeg decoders in WASM for video and audio (H.264, HEVC, AV1, DTS, AC-3, TrueHD), and a WebGL/WebGPU renderer for 10-bit and HDR | LGPL-3.0-or-later | Yes (LGPL-3.0 can be combined into an AGPL-3.0 work) | 1.4.0, 2026-11-29 | 407 stars, last commit 2026-12-16, one main author, docs mostly in Chinese | JS 1.29 to 1.44 MB (387 KB gzipped). Each WASM decoder 0.6 to 1.7 MB (0.2 to 0.4 MB gzipped) |
| [libav.js](https://github.com/Yahweasel/libav.js) with [libavjs-webcodecs-polyfill](https://github.com/ennuicastr/libavjs-webcodecs-polyfill) | FFmpeg in WASM as a toolkit (demux, decode), plus a WebCodecs stand-in | LGPL-2.1 / 0BSD | Yes | 6.11.9, 2026-11-16 / 0.5.5, 2025-07-04 | 535 stars | You build your own variant. No player included |
| [ffmpeg.wasm](https://github.com/ffmpegwasm/ffmpeg.wasm) | Whole FFmpeg in WASM for converting files | Wrapper MIT, core GPL-2.0-or-later | Yes | 0.12.15, 2025-01-07 | 18,041 stars, no release in almost two years | Core npm package is 64.7 MB unpacked. Built for converting whole files, not for streaming playback |
| [movi-player](https://github.com/MrUjjwalG/movi-player) | FFmpeg WASM demuxer plus WebCodecs, plays MKV with DTS and TrueHD | Apache-2.0 | Yes | 0.4.1, 2026-10-02 | 127 stars, young | npm package 155 MB unpacked |
| [mp4box.js](https://github.com/gpac/mp4box.js) | Reads and writes MP4 | BSD-3-Clause | Yes | 2.6.0, 2026-11-20 | 2,487 stars | Can't read MKV |
| [matroska.js](https://github.com/davidprojekt/matroska.js) | MKV reader in Rust compiled to WASM | AGPL-3.0 | Yes | none | 2 stars, experimental | Too young |

Mediabunny and libmedia were the two worth building with. Both were tried on every clip.

Browser support facts used below: Chrome and Edge play HEVC only with a hardware decoder (since Chrome 107), Firefox since 134 on Windows and 137 on Linux and Android, Safari since 11, and no browser ships its own software HEVC decoder ([caniuse](https://caniuse.com/hevc), [hevc.es, updated 2026-10-11](https://hevc.es/en/browsers-and-gpus)). MSE is in every current desktop and Android browser, and caniuse lists iPhone Safari as partial ([caniuse](https://caniuse.com/mediasource)); there it is called ManagedMediaSource.

### Four ways to play a file

The bench plays every clip four ways ([`src/play.ts`](../../trials/07-browser-formats/src/play.ts)):

1. **native**: hand the file to a `<video>` tag.
2. **remux**: Mediabunny rewrites the MKV into fragmented MP4 in the page and feeds it to MSE. The video is copied untouched, so the browser's own decoder (often hardware) and its HDR handling are used. DTS and AC-3 are decoded in WASM and re-encoded to AAC, or Opus where the browser has no AAC encoder (Chromium on Linux).
3. **webcodecs**: Mediabunny decodes in the page, the page draws frames on a canvas and plays sound through WebAudio. No HDR.
4. **libmedia**: libmedia's AVPlayer, which picks its own way and falls back to WASM decoders.

### Test clips

Made with FFmpeg test patterns only ([`make-clips.sh`](../../trials/07-browser-formats/make-clips.sh)). Each is 12 seconds with a big timecode and a beep every second, so a picture or a recording shows whether sound and picture line up.

| Clip | Video | Audio |
|---|---|---|
| `mkv-h264-dts.mkv` | H.264 High, 1280x720, 30 fps | DTS 5.1, 768 kb/s |
| `mkv-hevc10-hdr10-ac3.mkv` | HEVC Main10, 1920x1080, 24 fps, HDR10 (PQ, BT.2020, mastering display and light level metadata) | AC-3 5.1, 448 kb/s |
| `mkv-av1-opus.mkv` | AV1, 1920x1080, 30 fps | Opus stereo |
| `mp4-h264-aac.mp4` (control) | H.264 High, 1280x720 | AAC stereo |

### The device test

[`probe.html`](../../trials/07-browser-formats/probe.html) plays 16 one-second probe clips by each route and records what really played. Next to each result it records what the browser's own answers said (`canPlayType`, `MediaSource.isTypeSupported`, `MediaCapabilities.decodingInfo`, `VideoDecoder.isConfigSupported`). [`src/plan.ts`](../../trials/07-browser-formats/src/plan.ts) then picks a route per file in this order: native, remux, webcodecs, server. The result prints as JSON.

The runner ([`run.ts`](../../trials/07-browser-formats/run.ts)) runs the device test, then plays every clip by every route in a fresh tab, and checks whether the route the device test picked really played with sound.

## Results

Headless Playwright on a Linux computer: Chromium 160 (Chrome for Testing, with H.264 and AAC), Firefox 162 and WebKit 27.2 (the Linux WebKit, which uses GStreamer, not Apple's media code). Each clip played for 10 seconds. "First frame" is from pressing play to the first picture. CPU is the whole browser in percent of one core, averaged over the run. Full table: [`summary.md`](../../trials/07-browser-formats/results/summary.md).

### Which route played each clip (with sound)

| Clip | Chromium 160 | Firefox 162 | WebKit 27.2 |
|---|---|---|---|
| MKV H.264 + DTS | native: picture, **no sound**. remux: yes. webcodecs: yes. libmedia: yes | native: picture, **no sound**. remux: yes | native: stalls after 3 frames. remux: hangs. webcodecs: yes. libmedia: yes |
| MKV HEVC 10-bit HDR + AC-3 | native, remux, webcodecs: no (no HEVC decoder). libmedia: yes, in WASM | native: picture, no sound. remux: yes | native: stalls after 3 frames. remux: yes. webcodecs: yes |
| MKV AV1 + Opus | all four | native, remux | all four |
| MP4 H.264 + AAC | all four | native, remux | all four |

Firefox's webcodecs and libmedia routes failed only because this computer has no sound device, and Firefox's WebAudio never starts without one. Those two Firefox rows say nothing about real use.

### Cost of each route

| Browser | Clip | Route | First frame | Dropped / shown frames | CPU |
|---|---|---|---|---|---|
| Chromium | H.264 + DTS | remux | 233 ms | 0 / 306 | 18% |
| Chromium | H.264 + DTS | webcodecs | 349 ms | 0 / 301 | 25% |
| Chromium | H.264 + DTS | libmedia | 246 ms | 3 / 307 | 30% |
| Chromium | HEVC HDR + AC-3 | libmedia (WASM decode) | 348 ms | 2 / 243 | 116% |
| Chromium | AV1 + Opus | native | 31 ms | 0 / 305 | 24% |
| Chromium | AV1 + Opus | webcodecs | 334 ms | 0 / 300 | 44% |
| Chromium | MP4 control | native | 31 ms | 0 / 305 | 14% |
| Firefox | H.264 + DTS | remux | 332 ms | 0 / 301 | 23% |
| Firefox | HEVC HDR + AC-3 | remux | 224 ms | 0 / 241 | 28% |
| WebKit | H.264 + DTS | webcodecs | 415 ms | 0 / 301 | 219% |
| WebKit | HEVC HDR + AC-3 | remux | 221 ms | 1 / 237 | 86% |
| WebKit | MP4 control | native | 175 ms | 0 / 301 | 62% |

All browsers here decode video in software, so CPU is higher than it will be on a phone with hardware decoding. The useful part is the ratio: remux costs little more than native, and decoding in the page costs one and a half to five and a half times as much.

### Download size

| What the page loads | Raw | Gzipped |
|---|---|---|
| Mediabunny and the trial player | 671 KB | 173 KB |
| Plus the AC-3 decoder (only for AC-3 or E-AC-3 files) | 1.59 MB | 325 KB |
| Plus the DTS decoder (only for DTS files) | 2.19 MB | 452 KB |
| libmedia player (all chunks) | 1.44 MB | 387 KB |
| libmedia WASM for one file (video plus audio decoders and resampler) | 1.6 to 2.8 MB | about 0.6 to 0.9 MB |

The trial server sends files uncompressed, so the "JS + WASM downloaded" column in `summary.md` shows raw sizes. The audio decoders load only when a file needs them, so a plain MP4 costs 173 KB gzipped. In the real app Mediabunny could also load only when a file needs help.

### HDR on a normal screen

The test computer's browsers report no HDR screen. On it:

- Firefox (remux) and WebKit (remux and webcodecs) showed the HDR clip washed out: gray and low in contrast ([Firefox](../../trials/07-browser-formats/results/shots/firefox-hdr-remux.jpg), [WebKit](../../trials/07-browser-formats/results/shots/webkit-hdr-webcodecs.jpg)).
- libmedia in Chromium converted it to normal colors with its WebGL renderer ([picture](../../trials/07-browser-formats/results/shots/chromium-hdr-libmedia.jpg)), while decoding 1080p 10-bit HEVC in WASM at about 1.2 cores.

Phones and Macs may convert HDR for normal screens inside the system player, in which case the remux route looks right there. That can only be checked on the devices.

### The device test against reality

In the final run, every route the device test picked played the clip with sound, in all three engines (12 of 12). The browser's own answers were wrong 0 times in Chromium, 3 in Firefox and 5 in WebKit. WebKit said "probably" for AAC, AC-3 and E-AC-3 in MP4 and then stalled, and said "no" for DTS and for Opus in MKV and then played them. Firefox's three were the missing sound device.

Three fixes to the device test were needed before it matched. Each one applies to the real version:

1. **Probe muted, with one tap.** Browsers only start sound right after a tap. The first WebKit run failed every audio probe with "not allowed", and WebAudio stayed paused. Now the probes play muted (the sound is still decoded and counted), and one shared WebAudio context is started inside the tap.
2. **Audio probes need real-size video next to them.** WebKit played DTS on its own and next to 160x90 video, but stalled when the same DTS sat next to 1280x720 video in MKV. The audio probes now carry a 720p picture, and the surround codecs are 5.1 like real files.
3. **A route that hangs must fail fast.** Some routes never fire an event (WebAudio with no sound device, an encoder that never answers). Every probe now gives up after a fixed time.

The device test took 29 s in Chromium, 50 s in Firefox and 93 s in WebKit, most of it waiting on routes that fail. That is too slow for a first visit. The real version should run probes side by side, stop at the first route that works, and remember the result per browser.

It was still too careful once: WebKit's one-second MP4 probe stalled at the start, so the plan used remux for the MP4 control clip, which plays natively. Remux worked, so the cost was CPU, not a failed play.

### Other things found

- Chromium played the DTS MKV natively with no sound, and its `canPlayType` answered "probably" for H.264 in MKV. Nothing in the browser's own answers warns about the dropped audio. Only a probe that checks for decoded sound catches it (`webkitAudioDecodedByteCount` in Chrome, `mozHasAudio` in Firefox, `audioTracks` in Safari).
- In WebKit on Linux, remux hung when it had to turn DTS into AAC, while AC-3 copied straight through because that browser plays AC-3 in MP4. Safari's AAC encoder must be checked on the iPhone.
- Chromium on Linux has no WebCodecs AAC encoder, so remux re-encoded to Opus in MP4. MSE played it.
- libmedia keeps WASM memory after `destroy()`. Sixteen players in one tab crashed Chromium's tab. It is left out of the device test and runs only in fresh tabs here.
- The trial player converts the whole file as fast as it can and lets MSE hold it. Fine for 12 s clips. A real player must pause the conversion near its buffer goal, or a film will run out of memory.

## Recommendation

Viable on a computer. Use the fallback order below and decide the phone question in the device session.

1. Play the file as is when the device test says it plays with sound.
2. Otherwise remux in the page with Mediabunny: copy the video, convert DTS, AC-3 and E-AC-3 to AAC (or Opus) in a worker. Cheapest extra route, keeps hardware decoding and the system's HDR handling.
3. Otherwise decode in the page with Mediabunny and WebCodecs. Costs more CPU, and HDR is not converted.
4. Otherwise the server converts (the stage 0 fallback). This includes HEVC in browsers with no HEVC decoder: decoding 1080p HEVC in WASM took about 1.2 cores of a desktop processor, which a mid-range phone can't spare.

Why Mediabunny over libmedia: it is busier and more widely used (7,658 against 407 stars, both with commits this week), the remux route that matters most is about a hundred lines on top of it, it is smaller for the common case (173 KB gzipped against about 1 MB), and its docs are in English. libmedia did the most on its own (WASM HEVC, HDR to normal-screen conversion) and is the place to look if HDR on a normal screen turns out to matter. Licenses: MPL-2.0, LGPL-3.0-or-later and FFmpeg's LGPL-2.1-or-later can all ship inside an AGPL-3.0 web app, with their license texts and source kept available.

If the device session shows that remux doesn't play DTS or AC-3 files on the Android phone or the iPhone, take the fallback: browser-side formats move to after the beta, and the server converts.

## Device session checklist (waiting for device session)

Needs a mid-range Android phone in Chrome, an iPhone in Safari, and a computer browser (Chrome or Edge on Windows or a Mac, not headless). Serve the bench so the devices can reach it over HTTPS (MSE, WebCodecs and SharedArrayBuffer need a secure page), for example through trial 2's setup.

For each device:

1. Note the device, system version and browser version. Note whether the screen is HDR.
2. Open `probe.html`, tap "Start device test", keep the tab in front, and save the JSON it prints. Note how long it took.
3. In the same tab, open `index.html`. For each of the four clips, play with route "auto". Write down: did it play, did you hear the beep, did the beep line up with the timecode, did the picture stutter, and the first-frame time and dropped frames it prints.
4. Play each clip once more by every route by hand, and write down the same.
5. For the HDR clip on each route, take a photo or screenshot at about 3 s. Note whether the colors look normal or washed out, and on an HDR screen whether the highlights are brighter than the page's white.
6. On the Android phone: open `chrome://media-internals` on a computer with the phone connected for USB debugging, or watch the battery drop, and note whether video decoding was hardware.
7. On the iPhone: check that remux uses ManagedMediaSource and plays. Check DTS and AC-3 (converted to AAC) play with sound.
8. Compare the route "auto" picked with the route that worked best. Any miss is a device test bug to fix before stage 1.

Done when: all three devices have results in this file, and every "auto" route played with sound, or the fallback is written into the plan.

## How to run it again

See [`trials/07-browser-formats/README.md`](../../trials/07-browser-formats/README.md). In short: `bun install`, `./make-clips.sh`, `./fetch-libmedia-wasm.sh`, `bun run build`, `bunx playwright install chromium firefox webkit`, `bun run.ts`, `bun summarize.ts`.
