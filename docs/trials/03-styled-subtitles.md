# Trial 3: styled subtitles

**Question:** can styled subtitles (`.ass`: fonts, colours, positions, karaoke) be drawn in the browser with JASSUB, alongside Chromecast and inside isolated frames? Or should they be burned into the picture on the server?

**Status:** automated half done. JASSUB, burn-in and plain WebVTT all work in desktop browser engines, including inside sandboxed frames. The device half (a real iPhone, Chrome on a computer, a Chromecast) is still open and is done before stage 3 starts. The checklist is at the end.

Prototype: [`trials/01-03-playback/`](../../trials/01-03-playback/) (shared with trial 1).

## What was tested

- A hand-written `.ass` file: a yellow line in a custom font (Pacifico, SIL Open Font License) at the bottom, a cyan sign placed with `\pos`, and a magenta-on-white karaoke line (`\k`) placed top right. All sit on a flat grey band in the test video, so a test can count subtitle colours in a screenshot.
- Three ways to show it:
  1. **JASSUB** 2.5.38 (libass compiled to WebAssembly) drawing over the video in the browser.
  2. **Burned in** on the server with FFmpeg's `ass` filter, during the same HLS conversion as trial 1.
  3. **Plain WebVTT**, converted by FFmpeg from a plain `.srt`, for comparison.
- JASSUB inside a sandboxed frame, both with `sandbox="allow-scripts"` (opaque origin) and with `allow-scripts allow-same-origin`. The parent page opens the session and hands the frame only the video pass URLs, no sign-in and no session id.
- JASSUB with and without cross-origin isolation headers (`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy: require-corp`), which turn on `SharedArrayBuffer` and JASSUB's multi-threaded mode.

## Results from the automated run

Playwright with Chromium, Firefox and WebKit. The check pauses at 10.5 seconds, takes a screenshot of the player and counts pixels of each subtitle colour in the grey band.

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| JASSUB loads (`ready`) | 42 ms | 73 ms | 57 ms |
| JASSUB draws all three styles | yes | yes | can't be checked (see below) |
| Custom font file fetched | yes | yes | yes |
| Colours gone when JASSUB's layer is hidden | yes | yes | n/a |
| Burned in: all three colours in the picture | yes | yes | yes |
| WebVTT cue active and shown | yes | yes | yes |
| JASSUB in `allow-scripts` frame (opaque origin) | yes, 116 ms | yes, 132 ms | loads; video can't play (see below) |
| JASSUB in `allow-scripts allow-same-origin` frame | yes, 70 ms | yes, 131 ms | loads, 84 ms |
| JASSUB with cross-origin isolation | yes, 171 ms | yes, 287 ms | loads, 140 ms (see below) |

Pixel counts at 10.5 seconds, Chromium, JASSUB on: 2,400 yellow, 1,512 cyan, 587 magenta. With JASSUB's layer hidden: 0, 0, 0. Burned in, Chromium: 195 yellow, 1,733 cyan, 641 magenta. The thin yellow script strokes lose most of their colour to video compression; the bigger sans-serif text keeps it.

### What each finding means

- **JASSUB doesn't need `SharedArrayBuffer`.** Without cross-origin isolation it runs single-threaded and loaded in 42 to 73 ms. With isolation, `crossOriginIsolated` was `true`, `SharedArrayBuffer` was available, and JASSUB runs its multi-threaded build. For three lines of subtitles that made no visible difference, and start-up was slower. Isolation headers are only worth it for heavy typesetting, and they make every other resource on the page need CORS or `Cross-Origin-Resource-Policy` headers.
- **Isolated frames work, with one fix.** In a frame with an opaque origin (`sandbox="allow-scripts"`), JASSUB can't start its worker from the server's URL. Chromium also refuses a module worker made from a `blob:` URL there. A `data:` URL of the same worker script works in Chromium, Firefox and WebKit. The page fetches the worker script and passes JASSUB a `data:` URL when `self.origin` is `"null"`. Every file the frame loads (scripts, WebAssembly, fonts, subtitles, segments) also needs `Access-Control-Allow-Origin`, because an opaque origin is cross-origin to everything.
- **WebKit can't play hls.js video in an opaque-origin frame.** WebKit refuses the `blob:` URL that hls.js uses for its media source ("Not allowed to load local resource"), so the video never starts. JASSUB itself loads. With `allow-same-origin` it plays. Safari's own HLS player doesn't need a `blob:` URL, so an opaque frame on Safari should use it. The device session checks this.
- **WebKit pixel checks can't see JASSUB.** Playwright's WebKit on Linux never shows any canvas drawn from a worker, even a plain 2D fill with no JASSUB involved, so the screenshot checks are skipped for WebKit. JASSUB's own debug log showed it rendering frames there. Real Safari on an iPhone and a Mac is in the device checklist.
- **Burn-in costs little extra CPU but runs slower.** From `bench.sh`, converting the 150-second H.264 file to HLS: 32.7 CPU-seconds without subtitles, 34.5 with the `ass` filter (+5%). It ran at 20x real time instead of 33x, because libass draws on one thread and holds up the encoder. Heavy typesetting will cost more than these three lines. Burn-in also ties the conversion to one subtitle track: switching or turning off subtitles means a new FFmpeg run.
- **One flaky WebKit test.** With cross-origin isolation, WebKit's video didn't start in 2 of 6 full runs, both early ones (the test timed out waiting for playback). It passed when run alone and in the last four full runs. It may be Playwright's WebKit on Linux rather than Safari; the device session checks the same page on a real iPhone.
- **Burn-in starts a little slower.** The first burned-in segment was ready in about 500 ms, against a median of 365 ms without subtitles.
- **JASSUB's download.** The WebAssembly file is 2.0 MB (0.87 MB compressed with gzip), plus 106 KB of JavaScript and the fonts. It loads only when a styled subtitle track is picked.

## Licenses

The prototype's browser packages are not all on the allow list in `deny.toml` (which `cargo deny` checks for Rust crates only, not for these npm packages):

- **JASSUB 2.5.38:** `LGPL-2.1-or-later AND (FTL OR GPL-2.0-or-later) AND MIT AND MIT-Modern-Variant AND ISC AND NTP AND Zlib AND BSL-1.0` (its `package.json`). The LGPL part is FriBidi and the FreeType part is `FTL OR GPL-2.0-or-later`. Any libass build for the browser bundles these libraries, so another libass wrapper would carry the same licenses. These are generally treated as compatible with AGPL-3.0 (LGPL-2.1-or-later, and GPL-2.0-or-later taken as a later GPL version), but that is the maintainer's call.
- **Fonts:** Pacifico (`@expo-google-fonts/pacifico`, `MIT AND OFL-1.1`) and JASSUB's default font are under the SIL Open Font License. Almost every free font is, so the real web app will need OFL-1.1 for any font it ships.
- hls.js is Apache-2.0, which is on the list.

Before stage 1 uses JASSUB or ships a font, the maintainer needs to decide whether to add these licenses to the allow list for the web app. The trial only runs them on a test computer and ships nothing.

## Chromecast and styled subtitles

From Google's docs (not yet tried on a device):

- **The Cast receivers don't draw `.ass`.** The supported subtitle formats are TTML, WebVTT and CEA-608/708, and subtitle files must be served with CORS headers ([Supported Media: subtitles and closed captions](https://developers.google.com/cast/docs/media)). The receiver's text track manager handles WebVTT, TTML and CEA-608, one active track at a time ([Tracks](https://developers.google.com/cast/docs/web_receiver/tracks)). So Google's Default Media Receiver can show styled subtitles only if they are burned in.
- **JASSUB in our own receiver.** A custom Web Receiver is an HTML5 app that runs on the device ([Web Receiver overview](https://developers.google.com/cast/docs/web_receiver)), so JASSUB could in principle draw over its video. The docs give no memory or CPU limits for receiver apps. What is known about the hardware:
  - Chromecast 1st and 2nd generation: 512 MB of memory ([Wikipedia: Chromecast](https://en.wikipedia.org/wiki/Chromecast)). The 3rd generation is about 15% faster than the 2nd (same source).
  - Chromecast with Google TV: 2 GB (4K) and 1.5 GB (HD) ([Google support](https://support.google.com/chromecast/answer/12578818?hl=en)).
  - JASSUB itself drops to its smaller build and a 32 MB libass cache when the browser reports 2 GB of memory or less (`navigator.deviceMemory`). That is how JASSUB 2.5.38's own code is written, not a Cast doc.
  - JASSUB needs WebAssembly, workers and `OffscreenCanvas` (its README: [jassub](https://github.com/ThaUnknown/jassub)). Which of these each Cast device's browser has is not in Google's docs; it has to be tested.
- **CORS, HTTPS and the pass** are the same as for the video: see trial 1's "What a Chromecast needs from the video URLs".

## Recommended approach so far

- **In the browser: JASSUB** for `.ass` and `.ssa` tracks, single-threaded, no cross-origin isolation. It draws every libass feature, loads in about 0.1 s, and costs the server nothing.
- **Plain text subtitles (`.srt` and the like): WebVTT** everywhere, browser and Chromecast. FFmpeg converts them.
- **On a Chromecast: burn in by default** for styled tracks. Google's receivers can't draw `.ass`, and burn-in adds only about 5% CPU on top of a conversion the cast usually needs anyway. Try JASSUB in our own custom receiver on a Chromecast with Google TV once the test receiver exists (a separate stage 0 item). If it keeps up there, use it on capable devices and keep burn-in for older ones.
- **Isolated frames** (plugin or theme pages): JASSUB works there if the frame starts its worker from a `data:` URL and every file it loads sends CORS headers. On Safari, video in an opaque-origin frame needs Safari's own HLS player.

## Device checklist (waiting for device session)

Set-up as in trial 1: `TRIAL_ADDR=0.0.0.0:8740 cargo run --release` on a computer on the home network, `<address>` is its address. Each page logs what happened under the video.

### iPhone Safari (waiting for device session)

1. Open `http://<address>:8740/subs.html?mode=jassub`. Log should show "JASSUB ready". At about 10 seconds you should see the yellow script line at the bottom, the cyan sign top left of the grey band, and "Karaoke line" top right with its syllables turning magenta one by one.
2. Check the yellow line is in the curly Pacifico font, not a plain font.
3. Seek around with the scrubber. Subtitles should follow the new place within a second. Rotate the phone and go full screen; note whether subtitles still show in full screen (Safari's full-screen player may hide page overlays).
4. Open `http://<address>:8740/subs.html?mode=burn`. The same three lines should be in the picture. Compare sharpness with step 1.
5. Open `http://<address>:8740/subs.html?mode=vtt`. "Plain subtitle line" cues should show, and stay in full screen.
6. Open `http://<address>:8740/frame.html` (opaque frame). Note whether the video plays (Safari's own player) and whether "JASSUB ready" appears in the log.
7. Cross-origin isolation needs a secure page, and a plain HTTP address other than `localhost` isn't one, so on the iPhone `http://<address>:8740/coi/subs.html?mode=jassub` will log `crossOriginIsolated false`. Do this step once trial 2 has an HTTPS address: open `/coi/subs.html?mode=jassub` there; the log should show `crossOriginIsolated true`. Note whether anything looks different.

### Chrome on a computer (waiting for device session)

1. Open `http://localhost:8740/subs.html?mode=jassub`, then `?mode=burn` and `?mode=vtt`. Check the same things as iPhone steps 1 to 5.
2. Go full screen with the player's own button in JASSUB mode. Note whether the subtitles stay. (JASSUB draws on a layer next to the video; the real app will need its own full-screen wrapper.)
3. Open `http://localhost:8740/frame.html`, then `frame.html?sandbox=allow-scripts%20allow-same-origin`. Both should play with subtitles.
4. Open Chrome's Task Manager and note the memory of the tab in JASSUB mode against WebVTT mode.

### Chromecast (waiting for device session)

Needs Chrome on the computer running the server. If trial 1's Chromecast check showed that HTTP streams are blocked, do these once trial 2 has an HTTPS address.

1. Open `http://localhost:8740/subs.html?mode=burn&cast=1&cast_base=http://<address>:8740` and cast. The TV should show the three styled lines burned into the picture. Note sharpness on the TV.
2. Open `http://localhost:8740/subs.html?mode=vtt&cast=1&cast_base=http://<address>:8740` and cast. The TV should show "Plain subtitle line" cues in the receiver's own style.
3. JASSUB on the Chromecast needs our own receiver (`&receiver=<app id>`). This waits for the test receiver registered with Google. When it exists: cast `?mode=jassub` with it on a Chromecast with Google TV and, if one is available, an older Chromecast. Note whether subtitles draw, whether video stutters, and the frame time in JASSUB's debug log (`&debug=1`).
4. Note the Chromecast model.
