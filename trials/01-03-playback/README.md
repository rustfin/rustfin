# Trials 1 and 3: playback and styled subtitles (prototype)

Throwaway prototype for stage 0 trial 1 (playback) and trial 3 (styled subtitles). It is not part of Rustfin and will be rewritten, not reused. Results: [docs/trials/01-playback.md](../../docs/trials/01-playback.md) and [docs/trials/03-styled-subtitles.md](../../docs/trials/03-styled-subtitles.md).

License: AGPL-3.0-only, like the server.

## What it does

- Makes three 150-second test videos with FFmpeg on first start (`media/`, not committed): H.264 with AAC, HEVC 10-bit, and an MKV with AC-3 5.1 audio. Each shows `testsrc2`, a big running timecode, a flat grey band for subtitles, and a red bar along the bottom whose length tells the time of the frame.
- Converts them to HLS on demand with FFmpeg. A far seek restarts FFmpeg at the asked-for segment; ending or abandoning a session stops FFmpeg.
- Puts a video pass in every playlist, segment and subtitle URL (`/p/<pass>/<video>/...`). The pass is tied to one session and one video, needs no cookie, and stops working when the session ends or goes idle.
- Serves the test pages: `index.html` (playback and seeking), `subs.html` (JASSUB, plain WebVTT, or burned in on the server), `frame.html` (the subtitle page inside a sandboxed frame), and the same pages under `/coi/` with cross-origin isolation headers.

## Run it

Needs Rust, Bun and FFmpeg (with libx264, libx265 and libass).

```bash
bun install
bun build.ts          # copies hls.js, JASSUB and the Pacifico font into web/lib
cargo run --release   # first start makes the test videos (about a minute)
```

Then open <http://127.0.0.1:8740/>.

Settings, as environment variables:

| Variable | Default | What it does |
| --- | --- | --- |
| `TRIAL_ADDR` | `127.0.0.1:8740` | Address to listen on. |
| `TRIAL_IDLE_SECS` | `60` | A pass dies after this many seconds with no request. |
| `TRIAL_DURATION_SECS` | `150` | Length of the test videos. Delete `media/` after changing it. |
| `TRIAL_MEDIA_DIR` | `./media` | Where the test videos and segments go. |

The session API uses a stand-in sign-in cookie, and `/api/debug` lists sessions. This is fine on your own computer and nowhere else.

## Tests

```bash
cargo test                  # video passes, expiry, FFmpeg restarts and stops
bunx playwright install chromium firefox webkit
bunx playwright test        # starts its own server on port 8741
./bench.sh                  # CPU cost of each conversion and of burn-in
```

Playwright writes its numbers to `test-results/numbers.jsonl` and screenshots of each subtitle mode to `test-results/`.

## Device session

The checklists in the two trial docs use this kit. On a trusted home network:

```bash
TRIAL_ADDR=0.0.0.0:8740 cargo run --release
```

- iPhone: open `http://<computer's address>:8740/` in Safari.
- Chrome on the computer running the server: open `http://localhost:8740/?cast=1&cast_base=http://<computer's address>:8740`. The Cast button only shows on a secure page, and `localhost` counts as one. `cast_base` is the address the Chromecast uses to fetch the video.
- Stop the server with Ctrl+C when you are done.
