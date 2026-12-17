# Trial 7: playing more in the browser

Throwaway test bench for trial 7. It checks whether a browser can play MKV files, DTS and AC-3 audio, and HDR video with help from code that runs in the page, and whether a short device test predicts what really plays. The write-up is in [docs/trials/07-browser-formats.md](../../docs/trials/07-browser-formats.md).

Nothing here is part of Rustfin itself.

## Run it

You need Bun and FFmpeg (with libx264, libx265, libsvtav1, libopus and zscale).

```sh
bun install
./make-clips.sh            # test patterns only, about 10 s
./fetch-libmedia-wasm.sh   # libmedia's WASM decoders, pinned to 1.4.0
bun run build
bun server.ts              # http://127.0.0.1:8707/
```

Open `probe.html` for the device test, then `index.html` in the same tab to play the clips.

To run everything in headless Chromium, Firefox and WebKit and write `results/`:

```sh
bunx playwright install chromium firefox webkit
bun run.ts          # about 30 minutes for all three
bun summarize.ts    # writes results/summary.md and results/throttled/summary.md
bun test            # checks the route planner and the CPU calibration search
```

To run Chromium at phone speed (CPU slowed the way DevTools does, Slow 4G, a 412x915 touch screen), writing `results/throttled/`:

```sh
bun run.ts chromium --phone=mid                          # mid-tier phone, calibrated on this machine
bun run.ts chromium --phone=low                          # low-tier phone
bun run.ts chromium --cgroup=24                          # whole browser capped at 24% of one core instead
bun run.ts chromium --phone=mid --net=all --only=device  # device test with the probe clips on Slow 4G too
```

## What is in here

- `make-clips.sh` makes four 12 s clips and sixteen 1 s probe clips from FFmpeg test patterns.
- `src/play.ts` has the four ways to play a file: native, remux (Mediabunny to MSE), webcodecs (Mediabunny to canvas and WebAudio) and libmedia.
- `src/probe-page.ts` is the device test. `src/plan.ts` turns its result into a route per file.
- `run.ts` drives the browsers and measures first-frame time, dropped frames, CPU and download size, and in phone mode whether a route keeps up and the main thread's long tasks. `summarize.ts` turns the JSON into tables.
- `throttle.ts` holds the phone settings and DevTools' CPU calibration search.
- `results/` holds the JSON from the last run and pictures of the HDR clip.

## License

AGPL-3.0-only, like the rest of the repository. The libraries keep their own licenses: Mediabunny and its extensions are MPL-2.0, libmedia is LGPL-3.0-or-later, and the FFmpeg code inside both is LGPL-2.1-or-later.
