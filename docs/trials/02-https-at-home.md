# Trial 2: HTTPS at home

**Question:** can a home server get a certificate every device trusts, including a Chromecast, with no service run by the project? And which way of pointing a name at the server survives the router's DNS-rebinding protection?

**Status:** passed on a real iPhone (2026-12-23, see [Device results](#device-results)). The Chromecast part is still open and is done before stage 3 starts.

Prototype: [`trials/02-04-08-home-access/`](../../trials/02-04-08-home-access/). Trials 4 and 8 use the same binary.

## Approach

- The owner brings a domain. Here it is a throwaway domain bought for the trial, called "the trial domain" in every public file. Its name never goes in the repo, an issue or a PR.
- `cert` gets one wildcard certificate (`*.<trial domain>` and `<trial domain>`) from Let's Encrypt with ACME DNS-01. It writes the TXT records through the Cloudflare DNS API, waits until public DNS shows them, asks Let's Encrypt to check, saves `fullchain.pem` and `privkey.pem` (the key readable by its owner only), and deletes the TXT records, also when something fails. No port is opened. Only the wildcard is requested, so the Certificate Transparency logs never list a test hostname.
- `dns add` makes three test hostnames, each under a random 8-character label:
  - **A:** a public A record pointing at the server's LAN IPv4 address. This is the one rebinding protection is known to drop.
  - **B:** a public AAAA record pointing at the server's global IPv6 address. A global address is not a private range, so rebinding protection should leave it alone.
  - **C:** no public record. The maintainer adds a local DNS record for it on the router, pointing at the LAN IPv4 (split horizon).
- Every record is "DNS only" (`proxied: false`). Cloudflare's proxy is never used for video.
- `serve` answers HTTPS on port 8443 with the test page and the test stream. `--http-addr` adds the same app over plain HTTP, for check T2-d.
- The request log shows, per request, the client address, the hostname used, whether a cookie came with it, the status and the user agent. That shows which device fetched what, and over which name.

## Device results

2026-12-23, one home network, iPhone with iOS 27.3 at home on Wi-Fi, a router from the internet provider.

| Hostname | iPhone | Chromecast |
| --- | --- | --- |
| A (public record to LAN IPv4) | pass | open |
| B (global IPv6) | pass | open |
| C (router's local record) | not run: A and B work here, so nobody needs it | open |

| Check | Result |
| --- | --- |
| T2-a | Pass on A and B. No warning. |
| T2-b | Pass on A and B. The stream plays over HTTPS. |
| T2-e | This router has no DNS-rebinding protection: its DNS server gives the LAN address for A. So what protection does to A was not measured. |
| T2-f | Pass. The page opens full screen from the Home Screen. |
| T2-c, T2-d, T2-g | Open: they need the Chromecast. |

- The iPhone opened the links in Chrome, its default browser, not in Safari. Both use the phone's own web engine and its list of trusted certificates, so the result should be the same. Safari itself was not tried.
- The production certificate from Let's Encrypt (one wildcard, DNS-01) was made ahead of time and worked at once on both names.

**What it means for piece 10:** a public name that points at the LAN address is the first choice, because it needs nothing from the router. A second name, or a second record, for the global IPv6 address also works at home. A router with rebinding protection drops the first one; the server can find that out by asking the router's DNS server for its own name, and then says so.

## What is ready

- `cert`, `dns add / list / delete` and `serve` are built. `cargo test` passes (25 tests). The tests touch no router, firewall or real DNS.
- The Cloudflare client is tested against a fake API: every record is sent with `proxied: false` and the `rustfin-trial` tag; the token travels only in the `Authorization` header and is never printed.
- **Let's Encrypt staging, full DNS-01 run passed (2026-12-17):** `cert --zone <trial domain>` with a token limited to DNS edit on that one zone got a staging wildcard certificate (`*.<trial domain>` plus the bare name) in under a minute, and removed its two challenge records afterwards. The production run followed before the device session.
- `serve` was run on this machine with a throwaway self-signed certificate on loopback: the page, a pass, the playlist (HTTPS and plain HTTP) and a 1.3 MB first segment all returned `200`, `/status` listed the pass, and the pass returned `403` after its 3-second idle timeout. This proves the TLS wiring only, not trust on a device.
- The Cast receiver page is in `receiver/index.html`. It is hosted and registered with Google as a test receiver.

## Changes from the research design

- One binary for trials 2, 4 and 8, in the repo under `trials/`, as asked, in place of three throwaway binaries kept outside the repo.
- Hostname C gets no public record at all: only the router knows it, so a pass on C proves the router's local record works.
- **Cast sender:** the design said to cast from Chrome on the iPhone. Google's Cast web sender works in Chrome on a computer (and on Android), not in Chrome on iOS (from memory, not re-checked; the test page logs "Cast: not available" if so). The checklist casts from Chrome on a laptop.

## Before the sitting (agents, not the maintainer)

1. Buy the trial domain with privacy on. Put it on Cloudflare DNS. Make an API token with "DNS edit" on that zone only, and store it in 1Password.
2. Run `cert --zone <trial domain>` against staging until it passes, then `--production` once. Let's Encrypt limits how many certificates one domain can get each week (from memory: 50, and 5 for the same set of names), so do not loop on production.
3. Register the Cast developer account ($5), add the receiver page's HTTPS address as a custom receiver, and register the Chromecast's serial number. It takes 5 to 15 minutes and a reboot of the Chromecast, so do it days before.
4. Host `receiver/index.html` on Cloudflare Pages (static, no video goes through it).
5. On the server: make sure the computer's own firewall lets the home network reach TCP 8443 and 8080. Agents do not change it for the maintainer.

## Maintainer checklist for the sitting (the iPhone part is done)

Kit: router admin login, iPhone, Chromecast with Google TV (4K), a laptop with Chrome, the server.

Write every result in the table below as it happens.

1. **Router.** Log in. Write down the model and firmware version. Find whether it has DNS-rebinding protection (names vary: "DNS rebind protection", "rebind_protection", "private-address"). Write down whether it is on. Leave it as it is for now.
2. **Start the server.** On the server:
   ```bash
   export CF_API_TOKEN=...   # from 1Password
   B=trials/02-04-08-home-access/target/release/trial-home-access
   $B dns add --zone <trial domain>
   CAST_RECEIVER_APP_ID=<app id> $B serve --addr '[::]:8443' --http-addr '0.0.0.0:8080'
   ```
   `dns add` prints hostnames A, B and C. If it says B is "not testable", the server has no global IPv6: mark column B "not testable".
3. **Router record for C.** Add a local DNS record on the router: hostname C pointing at the LAN address `dns add` printed. Count the menus and taps it takes, and write down the menu path.
4. **iPhone, hostname C, then B, then A (T2-a, T2-b).** In Safari, open `https://<hostname>:8443/`. Pass means the padlock shows, no warning appears, and the page loads. Then tap "Start the test stream". Pass means the timecode runs. Watch the server log: the line should show the iPhone's address and the hostname you used.
5. **Home Screen (T2-f).** On whichever hostname passed, tap Share, "Add to Home Screen", then open it from the Home Screen. Pass means it opens full screen with no Safari bars.
6. **Chromecast over HTTPS (T2-c).** On the laptop, open `https://<hostname C>:8443/` in Chrome. Click "Start the test stream", then the Cast icon, and pick the Chromecast. Pass means the receiver shows "receiver ready", then "LOAD https://…", then the video plays. Repeat with B and A.
7. **Chromecast over plain HTTP (T2-d).** Still on the laptop page, type `http://<server LAN IPv4>:8080` in "Media address the TV gets", stop casting, start the stream again, and cast. Write down whether the TV plays. The receiver's log line says whether the media is "plain HTTP". The plan expects a failure; this records it.
8. **Chromecast's DNS (T2-g).** If the router (or a Pi-hole) shows a DNS query log, find the Chromecast's queries for the test hostnames. Write down whether it asked the router or another server such as `8.8.8.8`.
9. **Rebinding on and off (T2-e).** (In the combined running order this comes late, so earlier steps run on the router's normal settings.) With protection on, open hostname A on the iPhone and cast it from the laptop: write pass or fail for each. Turn protection off, wait a minute, repeat. Turn it back on. Write down the exact setting names and where they were.
10. **Teardown.** Remove the router record for C. Run `$B dns delete --zone <trial domain>`. Stop the server.

### Results

| Hostname | iPhone, rebinding on | iPhone, rebinding off | Chromecast, rebinding on | Chromecast, rebinding off |
| --- | --- | --- | --- | --- |
| A (public record to LAN IPv4) | | | | |
| B (global IPv6) | | | | |
| C (router's local record) | | | | |

Each cell: pass, fail or not testable.

| Check | Pass means | Result |
| --- | --- | --- |
| T2-a | iPhone Safari shows the padlock on C (and B if IPv6), no warning. | |
| T2-b | The test stream plays in iPhone Safari over HTTPS. | |
| T2-c | The Chromecast loads the custom receiver and plays the HTTPS stream. | |
| T2-d | Plain `http://` media on the Chromecast: record play or fail. | |
| T2-e | Hostname A with rebinding protection on: record iPhone and Chromecast separately. | |
| T2-f | "Add to Home Screen" opens full screen. | |
| T2-g | Record which DNS server the Chromecast asked. | |

Also write down: router model and firmware, the rebinding setting name, the menu path for a local record and how many taps it took.

## Fallback trigger

- Trial 2 fails if the Chromecast cannot play on any of A, B or C without router DNS work, or if C is the only route that passes and a typical owner could not add the record.
- Then HTTPS needs the owner's own domain, the setup wizard walks them through it, Chromecast is labelled as needing it, and the HTTPS guide moves into stage 1.
- Even on a pass, the guide records what rebinding protection did to hostname A.

## Still open

- Whether a registered custom receiver may load plain `http://` media. No source settled it before the sitting; check T2-d measures it.
- How other routers (Ubiquiti, Eero, Nest, ISP boxes, Pi-hole) treat a public record that points at a LAN address. Not researched; the guide marks them "unknown" until someone tests one.
