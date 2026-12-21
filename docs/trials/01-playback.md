# Trial 1: playback

**Question:** can one file be converted on the fly and seeked on iPhone Safari, Chrome and a Chromecast? And how should video passes work?

**Status:** passed on a real iPhone and on a Mac in Chrome (2026-12-17, see [Device results](#device-results)). The Chromecast part is still open and is done before stage 3 starts.

Prototype: [`trials/01-03-playback/`](../../trials/01-03-playback/). How to run it is in its README.

## What was built

A small Rust server (axum on tokio) that:

- makes three 150-second test videos with FFmpeg: H.264 with AAC, HEVC 10-bit, and an MKV with AC-3 5.1 audio. Each frame shows `testsrc2`, a big timecode, and a red bar along the bottom whose length gives the frame's time. A test reads that bar to check which moment is on screen, with no text recognition;
- converts any of them to HLS on demand, one FFmpeg per playback session;
- puts a video pass in every playlist, segment and subtitle URL;
- serves a bare test page with hls.js (Safari's own player on Apple devices), a "seek to a random place" button, a frame clock check and a log.

## How on-demand conversion and seeking work

1. The playlist is written in full before any segment exists: every 4-second segment of the file, ending with `#EXT-X-ENDLIST`. The player sees the whole timeline at once and can seek anywhere.
2. The first segment request starts FFmpeg at the start of the file. FFmpeg writes segments to a folder for the session. A segment only appears under its real name once it is complete (`-hls_flags temp_file`).
3. When the player asks for a segment that is ready, it gets it. When it asks for one up to 3 segments past FFmpeg's progress, the request waits for it. Anything further away, or behind where FFmpeg started, stops FFmpeg and starts a new one at that segment.
4. Every run of FFmpeg seeks with `-ss` before `-i` and keeps the source's own timestamps (`-copyts`). Keyframes are forced every 4 seconds counted from where the run started. Each run starts on a segment boundary, so segments made after a restart line up with ones made from the start.
5. FFmpeg stops when the session ends, when the pass goes idle, or when a far seek replaces it.

One bug turned up on the way and is worth keeping in mind for stage 1. FFmpeg's `-force_key_frames expr:` counts time from where the run started, even with `-copyts`. Written against the source's timeline, a restarted run made 8-second segments with the wrong numbers, and the player showed a frame 16 seconds away from where it said it was. The frame clock check in the browser tests caught it, and a Rust test now checks segments after a restart.

### Seek numbers

Automated run with Playwright: Chromium, Firefox and WebKit, 3 random seeks into each of the 3 files in each browser, one test at a time.

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| Seeks landed on the right frame | 9 of 9 | 9 of 9 | 9 of 9 |
| From seek to playing again, median | 632 ms | 669 ms | 567 ms |
| From seek to playing again, slowest | 736 ms | 1,005 ms | 1,041 ms |
| Largest gap between the frame clock and the player's time | 0.17 s | 0.11 s | 0.11 s |

These are from the final run. An earlier run of the same tests had one WebKit seek at 1.6 seconds; all others were under 1.1 seconds.

On the server, a far seek took 285 to 628 ms (median 313 ms) from stopping the old FFmpeg to the new first segment being ready, over 22 seeks. Starting a session took 260 to 656 ms (median 365 ms) to the first segment. By file, the median restart was 287 ms for H.264, 311 ms for the AC-3 MKV and 391 ms for HEVC 10-bit.

### CPU cost of the conversion

From `bench.sh`: each whole 150-second file, converted with the server's settings (x264 `veryfast`, 720p, 30 frames a second), on a 16-thread x86-64 desktop processor. Two runs gave the same numbers within 1%.

| Conversion | Speed | CPU time per minute of video |
| --- | --- | --- |
| H.264 + AAC to HLS (video re-encoded) | 33x real time | 13.1 CPU-seconds |
| HEVC 10-bit to H.264 | 25x real time | 16.5 CPU-seconds |
| MKV with AC-3 to H.264 + AAC | 32x real time | 13.1 CPU-seconds |
| Same MKV, video copied, only the audio converted | 79x real time | 0.8 CPU-seconds |

These are test patterns at 720p, which are easy to compress. Real films at 1080p will cost several times more. The numbers are good for comparing one path with another, not for promising a stream count.

## Video passes

Chromecast and AirPlay fetch the video themselves and never see the viewer's sign-in. So every video, playlist and subtitle URL carries its own pass:

- A pass is a random 48-hex-character token in the URL path: `/p/<pass>/<video>/index.m3u8`, then `/p/<pass>/<video>/0.ts` and so on. The playlist uses relative segment names, so every segment URL carries the pass with no rewriting.
- A pass belongs to one playback session and one video. Using it for another video gets `403`.
- No cookie is needed or read. Opening a session does need the sign-in cookie.
- The pass lives as long as the session is in use. Every playlist, segment, subtitle or keep-alive request counts, including a request that waits on FFmpeg. The player sends a keep-alive (`POST /p/<pass>/keepalive`) four times per idle period, so a long pause in a visible tab keeps it alive. The keep-alive takes the pass rather than the sign-in, so a Cast receiver can send one too.
- **Limit: browsers slow down timers in hidden tabs.** Chrome lets a silent tab that has been hidden for five minutes run its timers only about once a minute, and Safari may stop them entirely in the background. With the prototype's 60-second idle limit, a paused video in a tab left hidden for ten minutes can lose its pass, and the test page never opens a new one. The automated tests only pause a visible tab. The Chrome checklist below has a hidden-tab step.
- Ending the session, or no requests for the idle limit, kills the pass (`403` from then on) and stops FFmpeg.
- Media responses carry `Access-Control-Allow-Origin: *`. Cast and AirPlay receivers fetch from their own origin, and the pass in the URL is the only credential, so allowing any origin gives nothing away.

What the tests checked (all passing):

- Rust (`cargo test`, 3 tests against the real server and FFmpeg): media URLs work with no cookie; the session API refuses requests without the sign-in; a pass used for another video, or a made-up pass, gets `403`; after the session ends the playlist and segments get `403` and the FFmpeg process is gone; a pause three times longer than the idle limit, with keep-alives, keeps the pass working, and the pass dies after the idle limit with no requests; a far seek restarts FFmpeg, the old FFmpeg is gone, and segments from the new run sit on the source's timeline.
- Playwright, in all three browsers: a cookie-less client fetches the playlist and a segment of a live session (`200`, `Access-Control-Allow-Origin: *`); after "End session" it gets `403`; a tab closed without ending anything has its pass refused within the 6-second idle limit used in the tests; a pause twice as long as the idle limit, then a seek, plays on.

## Other findings

- **Chrome now says it can play HLS.** Playwright's Chromium answers `"maybe"` to `canPlayType("application/vnd.apple.mpegurl")`, so "use the browser's own player when `canPlayType` says so" no longer means "Safari only". The test page uses the browser's own player only on Apple's engine and hls.js everywhere else. `?engine=native` or `?engine=hlsjs` overrides it, and the page logs what it chose.
- **AC-3 audio only needs the audio converted.** For a file whose video already plays, copying the video and converting the audio costs about 6% of a full conversion (0.8 against 13.1 CPU-seconds a minute). The prototype always re-encodes the video. The real server should copy video when the device can play it.
- **HEVC can't go in MPEG-TS segments on Cast.** Google's media page says "HEVC is not supported on Transport Stream containers". The prototype always sends H.264 in TS. Sending HEVC to a Chromecast with Google TV would need fMP4 segments. (Source: [Supported Media for Google Cast](https://developers.google.com/cast/docs/media).)

## What a Chromecast needs from the video URLs

From Google's docs (not yet tried on a device):

- **CORS headers.** HLS and other adaptive formats are fetched with `XMLHttpRequest`, so the server must send CORS headers for playlists and segments, and for subtitle files too. ([Custom Web Receiver: Cross-Origin Resource Sharing](https://developers.google.com/cast/docs/web_receiver/basic), [Supported Media: delivery methods and subtitles](https://developers.google.com/cast/docs/media).) The prototype sends `Access-Control-Allow-Origin: *` on every response.
- **HTTPS.** A published receiver app must be served over HTTPS. Google's registration page says "the content loaded on the Web Receiver app may be served over HTTP" ([Registration](https://developers.google.com/cast/docs/registration)). Chrome blocks an HTTPS page's `XMLHttpRequest` to an HTTP address as mixed content, though, and a Cast receiver reported exactly that ([Stack Overflow, 2015](https://stackoverflow.com/questions/34063841/mixed-content-blocking-in-chrome-cast-receiver-app)). Google's Default Media Receiver is served over HTTPS, so plain-HTTP HLS from a home server will probably be blocked. The device session settles it. If it is blocked, trial 2 (HTTPS at home) is required for casting.
- **A pass in the URL.** The receiver fetches the URL it is given, with no cookie and no extra headers from the sender, so a token in the path works by design. The prototype puts the pass in the path, not the query string, so relative segment URLs keep it.
- **An address the Chromecast can reach.** The URL must use the server's address on the home network, never `localhost`.

## Recommended approach so far

- On-demand HLS with a full playlist up front, 4-second MPEG-TS segments, and one FFmpeg per session, restarted at the asked-for segment on a far seek. Seek-to-play was about 0.6 seconds in the middle and never over 1.6 seconds in any desktop browser engine.
- Video passes as above: a random token in the URL path, tied to one session and one video, kept alive by any use plus a keep-alive, and killed when the session ends or goes idle. Because hidden tabs slow their timers, stage 1 should either use an idle limit of several minutes or have the player open a new session when a pass gets `403`, and resume where it was.
- Copy the video and convert only the audio when the device can play the video. Convert the video only when it has to be.
- Still to do in stage 1: hold FFmpeg back when it gets far ahead of the player (the prototype runs it to the end of the file), hardware encoding, fMP4 segments for HEVC, and more than one quality.

## Device results

Run on 2026-12-17 on a home network, with the idle limit set to 120 seconds.

| Check | iPhone 17, iOS 27.3, Safari | Mac, Chrome 159 |
|---|---|---|
| H.264, HEVC 10-bit and MKV with AC-3 play with sound | Pass | Pass |
| Seeking | Pass: random places and the progress bar | Pass: 26 random seeks, playing again after a median of 319 ms, 849 ms at worst (the first far seek in HEVC) |
| Picture matches the player's time | Pass, judged by eye | Pass: within 0.2 s on every seek |
| Pause longer than the idle limit | Pass after 3 minutes with the page open, and after 3 minutes locked | Pass after two pauses of about 4.5 minutes |
| Browser's own HLS player | It is the one Safari uses | Plays and seeks too (Chrome 159 answers "maybe" for HLS) |

FFmpeg starts took 339 to 854 ms. While seeking, hls.js logged cancelled requests and one stalled buffer in Chrome, and recovered from each by itself.

The iPhone results are what the maintainer saw. The Mac's seek times come from the page's log. Not run: the second computer (Chrome, step 5), and a tab hidden for more than 5 minutes (Chrome, step 6), which is when Chrome slows its timers. The player must open a new session when its pass has died, so that case is handled either way.

## Device checklist

Set-up, on a computer on the home network with the prototype built (README in `trials/01-03-playback/`):

```bash
TRIAL_ADDR=0.0.0.0:8740 cargo run --release
```

Write down the computer's address on the home network; below it is `<address>`. Each page logs what happened under the video: copy the log into this doc after each step.

### iPhone Safari (done)

1. Open `http://<address>:8740/?video=h264`. Press play. Log should say `canPlayType(HLS)="probably"` or `"maybe"`, `using native`. Video plays (it starts muted: unmute it and check there is sound).
2. Press "Seek to a random place" 3 times. Each time the big timecode on screen should match the player's time within a second, and the log should show "playing again after … ms". Write down the three times.
3. Drag the scrubber to near the end, then near the start. Playback should resume within 2 seconds each time.
4. Repeat steps 1 and 2 with `?video=hevc10` and `?video=ac3`.
5. Pause for 3 minutes (the default idle limit is 60 seconds), then press play. It should carry on; the log should have no "keep-alive refused".
6. Lock the phone for 3 minutes with the page paused. Unlock and press play. Note whether it carries on (Safari may stop timers in the background).
7. Press "Check frame clock". Note whether it shows a time or "n/a" (Safari's own player may not let the page read video pixels).
8. AirPlay is trial 4, not this trial.

### Chrome on a computer (done, except steps 5 and 6)

1. On the computer running the server, open `http://localhost:8740/?video=h264`. Log should say `using hlsjs`.
2. Press "Seek to a random place" 5 times. Each line should show the frame clock within 0.5 s of the player's time.
3. Repeat with `?video=hevc10` and `?video=ac3`.
4. Repeat steps 1 and 2 with `&engine=native`. Note whether Chrome's own HLS player plays and seeks as well as hls.js.
5. On a second computer on the network, open `http://<address>:8740/` and repeat step 2.
6. Hidden tab: open `?video=h264`, pause, switch to another tab for 10 minutes, come back and press play. Note whether it carries on or the log shows "keep-alive refused" (Chrome slows timers in tabs hidden for over five minutes).

### Chromecast (open, before stage 3)

Needs Chrome on the computer running the server, and the Chromecast on the same network.

1. Open `http://localhost:8740/?video=h264&cast=1&cast_base=http://<address>:8740`. A Cast button appears above the log.
2. Press the Cast button and pick the Chromecast. The log shows "Cast: SESSION_STARTED", then "Cast: media loaded" or "Cast: load failed".
3. If it failed: note the error. The likely cause is that Google's receiver (served over HTTPS) won't load an HTTP stream. Then this step waits for trial 2 (HTTPS at home). Repeat it with an HTTPS address once trial 2 has one.
4. If it loaded: press "Seek the TV to a random place" 3 times. The timecode on the TV should match the time in the log within 2 seconds. Write down how long the TV took to show the new place.
5. Pause from the sender for 3 minutes, then play. Note whether it carries on.
6. Close the Chrome tab without stopping the cast while the TV is playing. Playback should carry on: the TV's own segment requests keep the pass alive. Note whether it plays to the end.
7. Start a new cast, pause it from the sender, then close the Chrome tab. With the TV paused nothing renews the pass (Google's receiver sends no keep-alive), so after the idle limit (60 seconds by default) the pass should die. Wait 2 minutes, press play on the TV's remote, and note what the TV shows.
8. Repeat steps 1 to 4 with `?video=hevc10` and `?video=ac3`.
9. Note the Chromecast model (Chromecast 3rd generation, Chromecast with Google TV HD or 4K, Google TV Streamer).
