# Trial 7: playing more in the browser

Status: automated half done on 2026-12-17, including the run at mid-range phone speed. Verdict under the new rule: **pass** (see [Verdict](#verdict-under-the-new-rule)). The device session (iPhone, Mac, TV browser) is still open and is done before stage 3 starts. The real Android phone check is in stage 4b.

Spec: [#1](https://github.com/rustfin/rustfin/issues/1), trial 7. The goal: a player that handles MKV, DTS audio and HDR color itself on a mid-range phone and a computer, and a device test whose results match what really plays. The fallback if it fails: browser-side formats move to after the beta, and the server converts.

### Plan change (2026-12-16)

There is no Android phone at hand. The maintainer changed the rule for this trial:

- Trial 7 now passes on a computer **and** in Chrome slowed down to the CPU speed of a mid-range phone.
- The check on a real mid-range Android phone moves to stage 4b. If it fails there, the same fallback applies: the server converts.
- The device session now covers only iPhone Safari, a Mac and the TV browser.

The test bench is in [`trials/07-browser-formats/`](../../trials/07-browser-formats/). Raw results are in [`trials/07-browser-formats/results/`](../../trials/07-browser-formats/results/), with every run in [`summary.md`](../../trials/07-browser-formats/results/summary.md) and the phone-speed runs in [`throttled/summary.md`](../../trials/07-browser-formats/results/throttled/summary.md).

## Short answer

It works on a computer and at mid-range phone speed. iPhone, Mac and TV are still open.

- **MKV with H.264 and DTS** played with sound in all three browser engines once the page helped. Chromium played the file by itself but with no sound at all, and said nothing about it. That silent failure is the main reason a device test is needed.
- **MKV with AV1 and Opus** played as is in all three engines.
- **HEVC 10-bit HDR with AC-3** played in Firefox and WebKit, by rewriting the file in the page. Headless Chromium has no HEVC decoder on this kind of machine (no graphics card access), so the device test sent it to the server, which is the right answer.
- **HDR on a normal screen** came out washed out (gray, low contrast) everywhere the browser drew it. Only libmedia's own renderer converted it properly. This needs the device session: phones and Macs convert HDR themselves, and headless Linux browsers don't.
- **The device test matched reality** for every clip in the final run: each route it picked in the browser really played, with sound (11 of 11; the twelfth pick was the server, for HEVC in Chromium). Getting there took three fixes to the test itself, described below. Each fix is a lesson for the real version.
- **At mid-range phone speed** (Chrome slowed 4.17 times, Slow 4G, phone screen), every route the device test picked in the browser played the whole clip with sound and no dropped frames. The DTS file took 3.8 s to its first frame, 3.2 s of it downloading the DTS decoder. The device test took 35 s, which is too slow for a first visit; a plan to cut it to about 1.3 s per file is [below](#making-the-device-test-fast-enough).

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

Firefox's webcodecs route failed on the HEVC clip because Firefox's WebCodecs does not offer HEVC here, although its `<video>` and MSE playback do. On the other clips, Firefox's webcodecs and libmedia routes failed because this computer has no sound device, and Firefox's WebAudio never starts without one; those failures say nothing about real use.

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

In the final run, every route the device test picked in the browser played the clip with sound, in all three engines (11 of 11). The twelfth pick was the server, for the HEVC clip in Chromium, which has no HEVC decoder here; only libmedia, which the recommended stack leaves out, played it there. The browser's own answers were wrong 0 times in Chromium, 3 in Firefox and 5 in WebKit. WebKit said "probably" for AAC, AC-3 and E-AC-3 in MP4 and then stalled, and said "no" for DTS and for Opus in MKV and then played them. Firefox's three were the missing sound device.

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

## Results at mid-range phone speed

Run on 2026-12-17 on a 16-thread x86-64 machine, headless Chromium 160, with `bun run.ts chromium --phone=mid` ([`run.ts`](../../trials/07-browser-formats/run.ts), [`throttle.ts`](../../trials/07-browser-formats/throttle.ts)). Full tables: [`throttled/summary.md`](../../trials/07-browser-formats/results/throttled/summary.md).

### How Chrome was slowed down

- **CPU: 4.17 times slower**, found the way Chrome DevTools finds its "mid-tier mobile" setting. DevTools' Calibrate button ([docs](https://developer.chrome.com/docs/devtools/settings/throttling)) runs Lighthouse's BenchmarkIndex, a short JavaScript benchmark, and searches for the slowdown at which this machine scores 1,000, the score DevTools uses for a mid-tier phone (it names a Pixel 5). It does the same for 264, a low-tier phone (a Moto G4 Power 2022). The runner repeats that search on each run, then slows the page with the same command DevTools sends (`Emulation.setCPUThrottlingRate`). This machine scored about 4,060 to 4,125 unslowed, which gave 4.17 to 4.21 for mid-tier and 14.79 to 15.96 for low-tier, close to DevTools' fixed 4x preset for mid-tier and well past its fixed 6x preset for low-tier.
- **Network: DevTools' Slow 4G preset**: 562.5 ms added to each request, 1.44 Mbit/s down, 675 kbit/s up. It applies to the page, scripts and WASM. The test clips come at full speed, because all four are above 1.44 Mbit/s (1.4 to 5.7 Mbit/s) and would stall on the network whatever the CPU did. One extra device test run put everything on Slow 4G.
- **Screen**: 412x915, touch, 2.625 pixels per point, and the start button is tapped.
- **Server**: sends scripts and WASM gzipped, as a real server would. The computer runs above sent them uncompressed.

What this leaves out. DevTools' CPU slowdown only slows the page's main thread. A busy loop in a worker ran at full speed with the page slowed 4 times, and Chrome refuses the setting on a worker ("Operation is only supported for pages, not workers"). So Mediabunny's WASM audio decoders, libmedia's WASM decoders and the browser's own video decoders ran at full desktop speed. To cover that, one more run capped the **whole browser** at 24% of one core on four cores (`--cgroup=24`). There the benchmark scored 804, below the mid-tier phone's 1,000, so the cap is harsher than one mid-tier phone core, and a phone has eight. CDP slowing also keeps the browser busy by itself: plain MP4 playback used 89% of a core slowed against 14% unslowed, so the CPU column says nothing under it.

### Which route played each clip, and kept up

Each clip played for its full 12 s. "Keeps up" means it played all 12 s in about real time: no stalls, no gaps in the sound, at most 1% of frames dropped. "Long tasks" are main-thread tasks over 50 ms that freeze the page: count, and the longest. `*` is the route the device test picked.

| Clip | Route | Mid-tier (4.17x) | Low-tier (15.7x) | Whole browser capped |
|---|---|---|---|---|
| MKV H.264 + DTS | native | picture, **no sound** | picture, no sound, 9 of 360 frames dropped | picture, no sound |
| MKV H.264 + DTS | remux `*` | keeps up, first frame 3,794 ms, 1 long task (90 ms) | keeps up, first frame 5,601 ms, 6 long tasks (longest 346 ms) | keeps up (3 of 360 dropped), first frame 5,698 ms |
| MKV H.264 + DTS | webcodecs | keeps up, first frame 3,551 ms | falls behind: 300 of 301 frames dropped | falls behind: 86 gaps in the sound |
| MKV HEVC HDR + AC-3 | native, remux, webcodecs | no HEVC decoder | no HEVC decoder | no HEVC decoder |
| MKV HEVC HDR + AC-3 | libmedia (WASM HEVC) | keeps up, first frame 8,221 ms, about 3 desktop cores | keeps up, first frame 8,805 ms | **did not start in 32 s** |
| MKV AV1 + Opus | native `*` | keeps up, first frame 63 ms | keeps up, first frame 759 ms, longest task 359 ms | 21 of 360 dropped |
| MKV AV1 + Opus | remux | keeps up, first frame 263 ms | keeps up, first frame 1,058 ms | 6 of 360 dropped |
| MKV AV1 + Opus | webcodecs | keeps up, first frame 391 ms | falls behind: 220 dropped, longest task 575 ms | falls behind: 268 dropped |
| MP4 H.264 + AAC | native `*` | keeps up, first frame 64 ms | 6 of 360 dropped | keeps up, first frame 240 ms |
| MP4 H.264 + AAC | remux | keeps up, first frame 227 ms | keeps up, first frame 793 ms | keeps up |
| MP4 H.264 + AAC | webcodecs | keeps up, first frame 350 ms | falls behind: 293 dropped | keeps up |

What it shows:

- At mid-tier speed every route that played kept up, with no dropped frames and at most one long task per clip (longest 108 ms).
- The routes that use the browser's own decoder (native and remux) still kept up when the whole browser was capped. Remux of the DTS file dropped 3 frames out of 360. On a phone that decodes H.264 in hardware this part costs less still.
- Decoding in the page (webcodecs) is the first route to fail when the CPU is short. At low-tier speed it fell behind on every clip.
- WASM HEVC (libmedia) played at mid-tier speed only because the CDP slowdown never reached its worker; it used about 3 desktop cores. With the whole browser capped it never started. HEVC in a browser with no HEVC decoder goes to the server, as the recommendation already says.
- The AV1 drops with the cap are software AV1 decoding at 1080p. Phones from the last few years decode AV1 in hardware; stage 4b checks that.

### Download on Slow 4G

Scripts and WASM as the phone downloads them, gzipped, and how long each download took:

| What the page loads | Gzipped | Download time |
|---|---|---|
| Mediabunny and the trial player (every page) | 172 KB | 1.5 s |
| AC-3 decoder (only for AC-3 or E-AC-3 files) | 326 KB | 2.4 s |
| DTS decoder (only for DTS files) | 455 KB | 3.2 s |
| libmedia player plus its HEVC, AC-3 and resampler WASM | 879 KB | 2.6 s for the largest file (they load side by side) |

The decoders load after the player, so a DTS file waits about 4.7 s for code on a first visit over Slow 4G. The first-frame times count from the tap, after the player had loaded, so most of the DTS file's 3.8 s is the decoder download. Native and remux start in 63 to 263 ms when no decoder is needed. Both decoders can be cached by the browser after the first visit, and the app could start loading the DTS decoder as soon as the library shows a DTS file, before the user presses play.

### The device test at phone speed

| Setup | Device test took | Long tasks during it |
|---|---|---|
| Computer, no slowdown (first run, above) | 29 s | not measured |
| Mid-tier CPU, Slow 4G for code | 35 s | 1 (64 ms) |
| Low-tier CPU, Slow 4G for code | 40 s | 28 (3.6 s in total, longest 290 ms) |
| Whole browser capped | 41 s | 17 (longest 139 ms) |
| Mid-tier CPU, Slow 4G for everything, probe clips included | **143 s** | 1 (77 ms) |

It picked the same route for every clip in all five setups, and each pick played, apart from the HEVC clip, which went to the server every time. It barely touches the main thread, so the page stays usable while it runs. The time goes into playing: each working probe plays 0.6 s of video and costs 0.6 to 1.0 s; a probe that fails because a codec is missing costs 2 to 13 ms.

On Slow 4G for everything it took 143 s, because the 16 probe clips are 4.1 MB and each request waits 562 ms first. The slow download also made three probes fail that work (decoding AAC, AC-3 and E-AC-3 in the page, from MP4): the media arrived too late, and the test counted that as "can't play". It changed no pick here, since a cheaper route had already passed, but on a browser where decoding in the page is the only route it would send playable files to the server.

### Making the device test fast enough

Proposal for the real version, cheapest first:

1. **Probe only what the file needs, in route order, and stop at the first route that works.** From the mid-tier run: a plain MP4 or AV1 MKV needs two probes (1.3 s). The DTS MKV needs four (2.6 s, plus 3.2 s for the DTS decoder, which playing it needs anyway). A codec with no decoder fails in milliseconds. All four test clips together: about 8.5 s, against 35 s for the full test.
2. **Remember the result per browser.** Key it by browser and version, keep it in the browser's storage and on the server for that device, and run again only when the browser updates. Every visit after the first costs nothing.
3. **Let the first play be the probe.** Start on the cheapest route the browser's own answers allow, and watch the first second of real playback: frames shown, sound decoded (`webkitAudioDecodedByteCount`, `mozHasAudio`, `audioTracks`), frames dropped. If it fails, switch to the next route. This catches the silent DTS case with no separate test, and it is the only check of "keeps up": a 0.6 s probe can't tell that page decoding will fall behind on a low-tier phone.
4. **Run the remaining probes in the background**, muted, when the page is idle, never before the first play.
5. **Download each probe clip whole before timing it**, so a slow network can't fail a codec. Smaller audio probes would help too: each carries 720p video (380 to 530 KB) because of WebKit's stall.

## Verdict under the new rule

**Pass.** The new rule asks for a computer and Chrome at mid-range phone CPU speed.

- On the computer, MKV with DTS and MKV with AV1 played with sound in all three engines, and MKV with HEVC and AC-3 in Firefox and WebKit. Chromium has no HEVC decoder here, so the device test sent that file to the server. Every pick in the browser played (11 of 11).
- At mid-range phone speed, the device test picked the same routes, and each pick in the browser played the full clip with sound and no dropped frames. The route that carries DTS and AC-3 (remux) also kept up with the whole browser capped below one phone core.
- HEVC HDR goes to the server in a browser with no HEVC decoder, and the device test said so every time. That is step 4 of the recommendation, not a failure of the trial: a browser can't play HEVC without a decoder, and WASM HEVC never started with the whole browser capped.

Still open, and not part of the pass:

- HDR shown on a normal screen came out washed out wherever the browser drew it. The device session checks it on the iPhone and the Mac.
- Stage 4b checks a real mid-range Android phone: hardware decoding, AV1, HEVC, and whether remux of DTS and AC-3 keeps up there. If it fails, the fallback applies: browser-side formats move to after the beta, and the server converts.

## Recommendation

Viable on a computer and at mid-range phone speed. Use the fallback order below. The real version needs the faster device test [described above](#making-the-device-test-fast-enough), and must watch the first seconds of playback, because only that shows whether page decoding keeps up on a slow phone.

1. Play the file as is when the device test says it plays with sound.
2. Otherwise remux in the page with Mediabunny: copy the video, convert DTS, AC-3 and E-AC-3 to AAC (or Opus) in a worker. Cheapest extra route, keeps hardware decoding and the system's HDR handling.
3. Otherwise decode in the page with Mediabunny and WebCodecs. Costs more CPU, and HDR is not converted.
4. Otherwise the server converts (the stage 0 fallback). This includes HEVC in browsers with no HEVC decoder: decoding 1080p HEVC in WASM took about 1.2 cores of a desktop processor, which a mid-range phone can't spare.

Why Mediabunny over libmedia: it is busier and more widely used (7,658 against 407 stars, both with commits this week), the remux route that matters most is about a hundred lines on top of it, it is smaller for the common case (173 KB gzipped against about 1 MB), and its docs are in English. libmedia did the most on its own (WASM HEVC, HDR to normal-screen conversion) and is the place to look if HDR on a normal screen turns out to matter. Licenses: MPL-2.0, LGPL-3.0-or-later and FFmpeg's LGPL-2.1-or-later can all ship inside an AGPL-3.0 web app, with their license texts and source kept available.

### Packages and their licenses

Every package the test bench installs on this computer (Linux, x86-64), read from each package's own `package.json`. The web app is AGPL-3.0-only, and the licensing map in `AGENTS.md` lets it (and this trial) use all of these.

| Package | Version | License | Used for |
|---|---|---|---|
| mediabunny | 1.66.8 | MPL-2.0 | Remux and webcodecs routes |
| @mediabunny/ac3, @mediabunny/dts | 1.66.8 | MPL-2.0; the FFmpeg code inside is LGPL-2.1-or-later | AC-3, E-AC-3 and DTS decoders |
| @libmedia/avplayer and the @libmedia packages it pulls in (avcodec, avformat, avnetwork, avpipeline, avprotocol, avrender, avutil, audioresample, audiostretchpitch) | 1.4.0 | LGPL-3.0-or-later | libmedia route |
| @libmedia/cheap, @libmedia/common | 1.4.0, 2.4.0 | MIT | libmedia route |
| ass-compiler, assjs, commander (pulled in by libmedia) | 0.1.16, 0.1.11, 13.1.0 | MIT | libmedia route |
| libmedia's WASM decoders (`fetch-libmedia-wasm.sh`, same 1.4.0 release) | 1.4.0 | LGPL-3.0-or-later; the FFmpeg code inside is LGPL-2.1-or-later | libmedia route |
| playwright, playwright-core | 1.66.0 | Apache-2.0 | Test runner only, never in a page |
| typescript, and its build for the computer it runs on (@typescript/typescript-linux-x64 here; bun.lock lists one per system) | 7.0.2 | Apache-2.0 | Type check only |
| @types/bun, bun-types, @types/node, undici-types, @types/dom-webcodecs, @types/dom-mediacapture-transform | various | MIT | Type check only |

`throttle.ts` also copies Lighthouse's benchmark function (Apache-2.0), with its notice kept in the comment.

If the device session shows that remux doesn't play DTS or AC-3 files on the iPhone, or stage 4b shows it on the Android phone, take the fallback: browser-side formats move to after the beta, and the server converts.

## Device session checklist (waiting for device session)

Needs an iPhone in Safari, a Mac (Safari, and Chrome if it is there) and the TV's browser. The Android phone moved to stage 4b (see the plan change at the top). Serve the bench so the devices can reach it over HTTPS (MSE, WebCodecs and SharedArrayBuffer need a secure page), for example through trial 2's setup.

For each device:

1. Note the device, system version and browser version. Note whether the screen is HDR.
2. Open `probe.html`, tap "Start device test", keep the tab in front, and save the JSON it prints. Note how long it took.
3. In the same tab, open `index.html`. For each of the four clips, play with route "auto". Write down: did it play, did you hear the beep, did the beep line up with the timecode, did the picture stutter, and the first-frame time and dropped frames it prints.
4. Play each clip once more by every route by hand, and write down the same.
5. For the HDR clip on each route, take a photo or screenshot at about 3 s. Note whether the colors look normal or washed out, and on an HDR screen whether the highlights are brighter than the page's white.
6. On the iPhone: check that remux uses ManagedMediaSource and plays. Check DTS and AC-3 (converted to AAC) play with sound.
7. On the Mac: note whether the HDR clip looks right in Safari by remux, since macOS may convert HDR for a normal screen itself.
8. On the TV browser: note whether it has MSE and WebCodecs at all (the device test JSON shows it). If neither, every file that doesn't play as is goes to the server.
9. Compare the route "auto" picked with the route that worked best. Any miss is a device test bug to fix before stage 1.

Done when: the iPhone, the Mac and the TV have results in this file, and every "auto" route played with sound, or the fallback is written into the plan.

## How to run it again

See [`trials/07-browser-formats/README.md`](../../trials/07-browser-formats/README.md). In short: `bun install`, `./make-clips.sh`, `./fetch-libmedia-wasm.sh`, `bun run build`, `bunx playwright install chromium firefox webkit`, `bun run.ts`, `bun summarize.ts`.

The phone-speed runs take 4 to 5 minutes each, the last one under 3:

```sh
bun run.ts chromium --phone=mid                          # mid-tier CPU, Slow 4G for code
bun run.ts chromium --phone=low                          # low-tier CPU
bun run.ts chromium --cgroup=24                          # whole browser capped (needs systemd user scopes)
bun run.ts chromium --phone=mid --net=all --only=device  # device test with Slow 4G for everything
bun summarize.ts
```
