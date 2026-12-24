# Trial 4: casting through video passes

**Question:** can a TV that carries no sign-in play a stream through a short-lived pass in the URL? What happens after a short pause, a long pause and an abandoned session?

**Status:** prototype built and tested on its own. The device half is **waiting for device session**. The checklist is at the end.

Prototype: [`trials/02-04-08-home-access/`](../../trials/02-04-08-home-access/), the `serve` command. It needs trial 2's certificate.

## Approach

A pass is a random 48-hex-character token. The page signs in (a stand-in cookie) and asks `POST /cast/start` for a pass for one stream. Every media URL carries the pass in its path:

```
/s/<pass>/test/index.m3u8
/s/<pass>/test/0.ts, 1.ts, ...
```

- **In the path, not the query string.** The playlist lists segments by relative name (`0.ts`), so each segment URL keeps the pass with no rewriting. A pass in the query string would be lost: relative URL resolution never carries the base's query over (RFC 3986, section 5.2.2).
- **No cookie.** Media routes never read cookies. Only `/cast/start` needs the sign-in.
- **One stream per pass.** The same pass on `/s/<pass>/test2/...` gets `403` (`test2` is the same video under another name, there only for this check).
- **Idle timeout.** Every playlist, segment or keep-alive request moves the pass's idle clock back to zero. No request for `PASS_IDLE_SECS` (default 30 minutes) and the pass is dead.
- **Hard cap.** `PASS_CAP_SECS` (default 4 hours) after it was made, the pass is dead however busy it is.
- **Dead is final.** A dead pass is removed, its FFmpeg stopped and its segments deleted. It returns `403` from then on.
- **Keep-alive, off by default.** Two tick boxes on the test page: "This page keeps the pass alive" (the sender calls `POST /s/<pass>/keepalive` four times per idle period) and "The Cast receiver keeps the pass alive" (the receiver does the same from the TV). Both are off at first, so the abandoned-session check sees the pass expire.
- **Logs show 4 characters.** The request log, `/status` and the receiver's on-screen log cut every pass to its first 4 characters.
- **`/status`** answers only from the server itself (loopback). It lists live passes with idle time and cap time left.
- **CORS:** media responses carry `Access-Control-Allow-Origin: *`; preflights allow the `Range` header; `Content-Range` and `Content-Length` are exposed. The pass is the only credential, so any origin may read.

The HLS conversion is trial 1's on-demand code (one FFmpeg per pass, restarted on a far seek), playing a 10 minute FFmpeg test pattern with a large timecode.

## What is ready

`cargo test` passes. The pass checks:

- On a test clock: a new pass works; it dies after the idle timeout and stays dead; uses every 100 seconds keep it alive past several idle periods; the hard cap wins over steady use; a wrong stream is refused while the pass lives on; `/status` shows only 4 characters.
- Through the real router and FFmpeg: a client with no cookie gets the playlist and a real segment (`200`, `video/mp2t`, `Access-Control-Allow-Origin: *`); `/cast/start` with no sign-in gets `401`; the other stream and a made-up pass get `403`; a keep-alive inside the timeout keeps the pass going; after 1.6 seconds of silence on a 1-second timeout the pass gets `403` and leaves `/status`; a pass with a 1-second cap dies while in use; `/status` refuses LAN and public addresses.
- The log redaction: a pass and a `token=` value in a logged path are cut to 4 characters.

## Changes from the research design

- The stream id sits in the path too (`/s/<pass>/<stream>/...`), so check T4-f is a path edit.
- No Apple TV is on hand. AirPlay is tested with an iPhone sending to a Mac running macOS's AirPlay Receiver. A Mac may play AirPlay video differently from an Apple TV, so a pass here is "works on a Mac receiver"; an Apple TV run stays open.
- Cast is sent from Chrome on a laptop, since Chrome on iOS has no web Cast sender (from memory, not re-checked).
- Sender and receiver keep-alives are built in as switches, so the fallback order (longer timeout, receiver renewal, sender keep-alive) can be tried in the same sitting.

## Before the sitting (agents)

- Trial 2's certificate, receiver hosting and Cast device registration.
- On the Mac: System Settings, General, AirDrop & Handoff, turn on **AirPlay Receiver**, and set "Allow AirPlay for" to "Anyone on the same network" (or "Current User" if the iPhone uses the same Apple Account). Needs macOS 12 or later on a supported Mac.

## Maintainer checklist for the sitting

Kit: iPhone, the Mac (AirPlay Receiver on), Chromecast with Google TV (4K), the laptop with Chrome, the server, a timer. The iPhone, Mac, Chromecast and server are on the same Wi-Fi.

Start the server for a quick run first (2 minute idle timeout):

```bash
PASS_IDLE_SECS=120 CAST_RECEIVER_APP_ID=<app id> $B serve --addr '[::]:8443'
```

1. **AirPlay through a pass (T4-a).** On the iPhone, open `https://<hostname C>:8443/` in Safari. Tap "Start the test stream", wait for the timecode to run, then tap **AirPlay** (or the AirPlay icon in the player) and pick the Mac. Pass means the video plays on the Mac. In the server log, look at the segment lines: the client address should be the Mac's, the user agent should not be the iPhone's Safari, and `cookie=no`. Write down the user agent you saw. If the lines still come from the iPhone, the iPhone is mirroring rather than handing over the URL: write that down.
2. **Chromecast through a pass (T4-b).** On the laptop, open the same page in Chrome, start the stream, click the Cast icon and pick the Chromecast. Pass means it plays on the TV, and the log shows the Chromecast's address with `cookie=no`.
3. **Short pause (T4-c).** Pause on the TV (or the sender) for 60 seconds, under the 2 minute timeout. Resume. Pass means it carries on from the same timecode with no error.
4. **Long pause (T4-d).** Pause for 3 minutes, over the timeout, with both keep-alive boxes unticked. Resume. Pass means it resumes cleanly or shows a clear error that one tap fixes. A hang or a blank screen is a fail. Write down what each of AirPlay and Chromecast did. If either failed, tick "This page keeps the pass alive", start again, pause 3 minutes, resume, and write down the result. Then the same with "The Cast receiver keeps the pass alive" on the Chromecast.
5. **Abandoned session (T4-e).** Start casting, then close the laptop tab (or lock the iPhone) and leave the TV alone. Copy the "Pass URL" shown on the page first. After 2.5 minutes, on the laptop:
   ```bash
   curl -sk -o /dev/null -w '%{http_code}\n' '<pass URL>'
   ```
   Pass means `403`. On the server, `curl -sk https://127.0.0.1:8443/status` must no longer list the pass.
6. **Wrong stream (T4-f).** With a live pass, run the same `curl` with `/test/` changed to `/test2/` in the URL. Pass means `403` (and the right URL still gives `200`).
7. **Log check (T4-g).** Scroll the server log. Pass means no line shows a whole pass, only 4 characters and `…`.
8. **Realistic run.** Restart the server with the default 30 minute timeout. Start AirPlay and Chromecast, pause both, and let them sit through the trial 7 slot. Resume after about 30 minutes and write down what each did.

### Results

| Check | Pass means | AirPlay (Mac) | Chromecast |
| --- | --- | --- | --- |
| T4-a / T4-b | Plays through the pass, no login, log shows `cookie=no` from the receiver's address. | | |
| T4-c | Short pause resumes with no error. | | |
| T4-d | Long pause: resumes, or a clear error that one tap fixes. | | |
| T4-d, sender keep-alive | Same, with the page's keep-alive on. | | |
| T4-d, receiver keep-alive | Same, with the receiver's keep-alive on. | not applicable | |
| T4-e | Abandoned pass returns `403` and leaves `/status`. | | |
| T4-f | Pass for one stream refused on another. | | |
| T4-g | Logs show only 4 characters of a pass. | | |

Also write down the user agent each receiver sent.

## Fallback trigger

- Fail if a TV cannot play through a pass at all, if a long pause leaves it hung or blank, or if an abandoned pass stays valid past its hard cap.
- Fallbacks, in order: a longer idle timeout, the receiver renewing the pass, a sender keep-alive.
- If AirPlay still hangs after a long pause, casting ships for Chromecast first and AirPlay is labelled "short pauses only".
