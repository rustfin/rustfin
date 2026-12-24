# Trials 2, 4 and 8: HTTPS at home, casting passes, outside access (prototype)

Throwaway prototype for stage 0 trial 2 (HTTPS at home), trial 4 (casting through video passes) and trial 8 (safe outside access with no central relay). It is not part of Rustfin and will be rewritten, not reused. Write-ups and the device checklists: [02-https-at-home.md](../../docs/trials/02-https-at-home.md), [04-casting-passes.md](../../docs/trials/04-casting-passes.md) and [08-outside-access.md](../../docs/trials/08-outside-access.md).

License: AGPL-3.0-only, like the server.

## What it does

One binary, `trial-home-access`, with four commands:

| Command | What it does |
| --- | --- |
| `cert` | Gets a wildcard certificate (`*.<domain>` and `<domain>`) from Let's Encrypt through ACME DNS-01, writing the TXT records through the Cloudflare DNS API. Staging unless `--production`. `--account-only` makes a throwaway staging account and needs no domain. |
| `dns add / list / delete` | Makes the three test hostnames under random labels: A (a public A record to the LAN IPv4), B (an AAAA record to the global IPv6) and C (a label for a local record you add on the router by hand). Every record is DNS only, never proxied, and tagged `rustfin-trial`, so `delete` removes exactly those. |
| `serve` | HTTPS on port 8443 (axum and rustls): the test page, a 10 minute HLS test stream through video passes, `/status`, and a request log. `--http-addr` adds a plain HTTP listener for the "plain HTTP on a Chromecast" check. |
| `net` | Network check: the router's outside address over UPnP, the public address from outside, a CGNAT verdict in plain words, a port mapping (UPnP, then PCP or NAT-PMP), a DDNS update of the outside name, a one-time outside-check link and QR code, and a hairpin test. |

`ipv6-port.py` asks a router over PCP to let one port in over IPv6. The binary can't do that; trial 8 needed it on a home with a shared IPv4 address.

The Cast receiver page is in [`receiver/`](receiver/). It is static and needs HTTPS hosting (Cloudflare Pages, later). It plays the HLS URL the sender gives it and writes a log on the TV screen.

The video is made by FFmpeg from `testsrc2` and a sine tone, with a big timecode. The HLS code is taken from the trial 1 prototype, without subtitles.

## Run it

Needs Rust and FFmpeg with libx264.

```bash
cargo build --release
B=target/release/trial-home-access

export CF_API_TOKEN=...          # Cloudflare token with DNS edit on the trial domain only; never printed
$B cert --zone <trial domain>                 # staging first: browsers will warn
$B cert --zone <trial domain> --production    # the real one, once staging works
$B dns add --zone <trial domain>              # prints hostnames A, B and C
CAST_RECEIVER_APP_ID=<app id> $B serve --addr '[::]:8443' --http-addr '0.0.0.0:8080'
$B net --zone <trial domain> --cert-dir certs # trial 8; opens a port on the router
$B dns delete --zone <trial domain>           # teardown
```

Settings, as environment variables:

| Variable | Default | What it does |
| --- | --- | --- |
| `CF_API_TOKEN` | none | Cloudflare API token for `cert`, `dns` and `net`. Read from the environment only, never printed or saved. |
| `PASS_IDLE_SECS` | `1800` | A pass dies after this many seconds with no request. Use `120` for a quick run. |
| `PASS_CAP_SECS` | `14400` | A pass dies this many seconds after it was made, however busy it is. |
| `CAST_RECEIVER_APP_ID` | none | The custom receiver's app id. Unset means Google's Default Media Receiver. |
| `TRIAL_VIDEO_SECS` | `600` | Length of the test video. A new length makes a new file. |
| `TRIAL_MEDIA_DIR` | `./media` | Where the test video and segments go. |

Routes:

| Route | Who uses it |
| --- | --- |
| `GET /` | The test page: start the stream, AirPlay button, Cast button, log. |
| `POST /api/login`, `POST /cast/start` | The page. A stand-in sign-in cookie, then a new pass for one stream. |
| `GET /s/<pass>/<stream>/index.m3u8`, `.../<n>.ts` | The player or the TV. No cookie needed. |
| `POST /s/<pass>/keepalive` | The page or the receiver, if keep-alive is ticked. |
| `GET /status` | Only from this machine: live passes (first 4 characters) and time left. |
| `GET /check?token=`, `GET /ping?token=` | Trial 8 outside check, on the phone. |

The request log prints one line per request: client address, whether a cookie was sent, status, method, hostname and path (passes cut to 4 characters), and user agent.

## Tests

```bash
cargo test
```

- Pass rules, on a test clock: expiry after the idle timeout, each use extending it, the hard cap winning over activity, a wrong stream refused, `/status` showing only a prefix.
- The real router and FFmpeg: a cookie-less client fetches the playlist and a segment through the pass; the other stream, a made-up pass, an idle pass and a capped pass get `403`; `/status` answers only on loopback; CORS lets any origin send `Range` and read `Content-Range`.
- The CGNAT classifier (`100.64.0.0/10`, private, link-local, equal and different addresses) and the outside-source check.
- Random labels: valid DNS labels, no repeats in 2,000, every character used.
- The Cloudflare client against a fake API: every record sent with `proxied: false` and the tag, the token only in the `Authorization` header.

Nothing in the tests touches a router, a firewall or real DNS.
