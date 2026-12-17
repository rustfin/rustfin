# Trial 8: safe outside access with no central relay

**Question:** can an owner reach their server from outside the home, over HTTPS, with no relay run by the project? Can the server tell when that is impossible (CGNAT) and say so in plain words?

**Status:** prototype built and tested on its own. The device half is **waiting for device session**. The checklist is at the end.

Prototype: [`trials/02-04-08-home-access/`](../../trials/02-04-08-home-access/), the `net` command. It reuses trial 2's certificate and server.

## Approach

The recommended route is a port mapping on the owner's router, the owner's own domain and certificate, and DDNS. The written fallback is a guided Tailscale setup.

`net` does this, in order, and prints each result:

1. **This machine's addresses.** The LAN IPv4 and global IPv6 the system would send from. It asks the system for the route; no packet is sent.
2. **The router's outside address**, over UPnP (`igd-next`).
3. **The public address seen from outside**, from Cloudflare's trace page at `https://1.1.1.1/cdn-cgi/trace`. Cloudflare is already the DNS host, so no new outside party is contacted.
4. **A verdict in plain words:**

   | Router's outside address | Verdict |
   | --- | --- |
   | In `100.64.0.0/10` | CGNAT: the provider shares one address between homes. Opening a port will not help; use the Tailscale guide. |
   | Private or link-local (`10/8`, `172.16/12`, `192.168/16`, `169.254/16`) | Another router sits in front (double NAT). |
   | Public, equal to the outside address | Direct: a port mapping can work. |
   | Public, different from the outside address | Something else shares the line, most likely CGNAT. |
   | No answer from the router | Unknown: turn on UPnP or forward the port by hand. |

5. **A port mapping**, unless `--no-map`: UPnP first, then PCP and NAT-PMP (`crab_nat`). The lease is 2 hours by default, so a forgotten mapping closes by itself; `Ctrl-C` removes it at once. If every method fails, it prints the fix: turn on UPnP or NAT-PMP, or forward the port by hand, with the port and address to use.
6. **DDNS.** The outside name (`<random label>.<trial domain>`) is pointed at the public address through the Cloudflare API, DNS only. While running, it checks every 30 seconds and corrects the record if the public address changed or someone edited it.
7. **The outside check.** With `--cert-dir`, it starts the HTTPS server and prints a one-time link and a QR code in the terminal: `https://<outside name>:<port>/check?token=<token>`. The phone opens it on mobile data. The page calls `/ping?token=...`. The server passes it only if the request came from a public address that is not the home's own public address. A failed try (from Wi-Fi, or looped back) does not use up the link; a pass does.
8. **Hairpin.** The server calls its own outside name through the public address. If the answer comes back, the router loops traffic back inside, and home devices can use the outside name too.

## What is ready

- `net` is built. **It has not been run for real**: it would change the router on this machine's network. Only its parts are tested.
- `cargo test` covers the verdict table above, including both edges of `100.64.0.0/10`, `172.32.0.1` as public, missing answers, and that every verdict has plain words; the outside-source rule (home's own address, private, CGNAT, link-local, ULA, loopback and IPv4-mapped IPv6 all refused; public IPv4 and IPv6 accepted); the one-time link (wrong token refused, Wi-Fi and looped-back tries do not use it up, a pass from outside does, a second pass is refused); the hairpin answer; parsing the echo reply; and DDNS patching an out-of-date record through a fake Cloudflare API.
- Crates checked on crates.io on 2026-12-17: `instant-acme` 0.8.6, `igd-next` 0.18.0, `crab_nat` 0.8.2 (last release 2026-12-13, covers both PCP and NAT-PMP), `qrcode` 0.15.0, `axum-server` 0.9.2.

## Changes from the research design

- The public address comes from Cloudflare's trace page in place of a separate IP-echo service, so check T8-g ("nothing but the DNS host and the certificate authority was contacted") can pass.
- The hairpin test is run by the server itself as well as by the phone.
- The outside link survives failed tries, so the maintainer can open it on Wi-Fi by mistake and try again on mobile data.

## Before the sitting (agents)

- Trial 2's certificate on the server.
- Write the Tailscale guide steps for the fallback run (install on the server, install the app on a second phone, open the server's Tailscale address).

## Maintainer checklist for the sitting

Kit: router admin login, the iPhone with mobile data, a second phone or the same phone's hotspot, a laptop, the server.

This trial comes last in the sitting: it turns the phone's Wi-Fi off and changes router settings.

1. **Router.** In the router's settings, find UPnP (sometimes "UPnP IGD", "NAT-PMP" or "automatic port forwarding"). Write down the setting name, where it was, and whether it is on. Turn it on if it is off, and note that you did.
2. **Run the check.** On the server:
   ```bash
   export CF_API_TOKEN=...
   $B net --zone <trial domain> --cert-dir certs
   ```
   Write down the verdict line, which mapping method worked (UPnP, PCP or NAT-PMP), and the hairpin line. Leave it running.
3. **Outside, on mobile data (T8-a, T8-f).** Turn Wi-Fi off on the iPhone. Scan the QR code from the terminal (or type the link). Pass means the padlock shows with no warning and the page says "PASS: Reached from outside your home". The terminal shows "outside check: from a public address -> PASS".
4. **Stream outside (T8-b).** On the same page, tap "Then play the test stream for a minute", start the stream, and watch for 60 seconds. Pass means no stall.
5. **Hairpin from the phone.** Turn Wi-Fi back on. Open the same outside link. Write down whether it loads. Compare with the server's hairpin line.
6. **DDNS (T8-e).** In the Cloudflare dashboard, change the outside name's A record to `192.0.2.1` and save. Start a timer. Pass means the terminal says "DDNS: record corrected" within one minute and the dashboard shows the home address again.
7. **Outbound contacts (T8-g).** Before stopping, run on the server: `sudo ss -tnp | grep trial-home`. Write down the remote addresses. Pass means only Cloudflare, Let's Encrypt and the home devices appear. (A full packet capture is better if time allows.)
8. **UPnP off (T8-d).** `Ctrl-C` the server (it removes the mapping). Turn UPnP off on the router. Run step 2 again. Pass means it prints a plain message with a fix (turn on UPnP, or forward port 8443 to the server by hand), with no crash and no silent failure. Turn UPnP back to how it was in step 1.
9. **CGNAT run (T8-c).** Connect the laptop to the phone's hotspot (mobile data). Copy the binary to the laptop (or build it there) and run `net --no-map` on the laptop, with no `--zone`. A phone hotspot does not answer UPnP, so the expected verdict is "unknown", whose message says a hotspot cannot take outside connections and points to the Tailscale guide. Pass means that verdict (or CGNAT, or another router in front) and a clean stop. Write down the exact verdict. Also check that step 2's verdict on the home Wi-Fi was right for this home's line.
10. **Teardown.** `Ctrl-C` everything. Run `$B dns delete --zone <trial domain>`. Put the router's UPnP setting back. After the sitting, revoke the Cloudflare token.

### Results

| Check | Pass means | Result |
| --- | --- | --- |
| T8-a | Phone on mobile data opens the HTTPS page with a valid certificate. | |
| T8-b | Phone on mobile data plays the stream for 60 seconds, no stall. | |
| T8-c | CGNAT verdict right on home Wi-Fi and on the hotspot. | |
| T8-d | With UPnP off, a plain message with a fix. | |
| T8-e | DDNS corrects the record within one minute. | |
| T8-f | Outside check passes with no service of ours involved. | |
| T8-g | Only the DNS host, the certificate authority and home devices contacted. | |

Also write down: the router's UPnP setting name and menu path, the mapping method that worked, the hairpin result from the server and from the phone.

## Fallback trigger

- Fail if T8-a or T8-b cannot pass on this home network, if the router will not open a port with UPnP on, or if the CGNAT verdict is wrong.
- Then outside access becomes a guided reverse proxy and Tailscale setup, and the outside-access steps in stages 1 and 4a become "set up by following the guide".
- One home network is one sample. A pass means "works on a good case". The guide keeps the CGNAT stop and the Tailscale path either way.
