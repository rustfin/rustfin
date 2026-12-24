# Trial 8: safe outside access with no central relay

**Question:** can an owner reach their server from outside the home, over HTTPS, with no relay run by the project? Can the server tell when that is impossible (CGNAT) and say so in plain words?

**Status:** run on one home (2026-12-23, see [Device results](#device-results)), with a mixed result. A phone on mobile data reached the server and played the stream, over IPv6. By the letter of the [fallback trigger](#fallback-trigger) the trial failed all the same, because the verdict about the shared IPv4 address was wrong. Opening an IPv4 port has not been tried on a home where that is possible. Which route Rustfin takes is decided in the spec of stage 1 (#11).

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

5. **A port mapping**, unless `--no-map`: UPnP first, then PCP and NAT-PMP (`crab_nat`). The lease is 2 hours by default, so a forgotten mapping closes by itself; `Ctrl-C` removes it once the outside check is running (see the gaps under [Device results](#device-results)). If every method fails, it prints the fix: turn on UPnP or NAT-PMP, or forward the port by hand, with the port and address to use.
6. **DDNS.** The outside name (`<random label>.<trial domain>`) is pointed at the public address through the Cloudflare API, DNS only. While running, it checks every 30 seconds and corrects the record if the public address changed or someone edited it.
7. **The outside check.** With `--cert-dir`, it starts the HTTPS server and prints a one-time link and a QR code in the terminal: `https://<outside name>:<port>/check?token=<token>`. The phone opens it on mobile data. The page calls `/ping?token=...`. The server passes it only if the request came from a public address that is not the home's own public address. A failed try (looped back, or from Wi-Fi over IPv4) does not use up the link; a pass does. Over IPv6 a try from Wi-Fi passes by mistake: see the gaps.
8. **Hairpin.** The server calls its own outside name through the public address. If the answer comes back, the router loops traffic back inside, and home devices can use the outside name too.

## Device results

2026-12-23, one home network: a router from the internet provider with UPnP, NAT-PMP and PCP on as delivered, a global IPv6 address, and an iPhone on mobile data.

**IPv4 can't work here, and the prototype said the wrong thing.** The provider shares the public address, but the router doesn't say so in the way the verdict table expects. `net` answered "unknown: turn on UPnP", while UPnP was on. What gave it away, all of it read only:

| Question | Answer on this home |
| --- | --- |
| UPnP `GetStatusInfo` and `GetExternalIPAddress` | "Connected", with an **empty** address |
| NAT-PMP, public address request | Result 3, "network failure" |
| A ping to the home's public address with a TTL of 1 | The router answers "time to live exceeded". A router that has this address itself would answer the ping |
| The next hop that answers | A private `10.x` address |

The TTL check needs no help from the router's settings, so it also works with UPnP off.

**IPv6 works.** The router blocks everything from outside by default. Over PCP it opened one TCP port to one address for a limited time (2 minutes at least, also when asked for less), without a change in its settings ([`ipv6-port.py`](../../trials/02-04-08-home-access/ipv6-port.py)). UPnP can't do that on this router: it lacks the service for IPv6 openings.

| Check | Result |
| --- | --- |
| Before the request, from a server outside | Page and ping time out |
| After it, from the same server | Page with a valid certificate; 1.3 MB pieces of the stream in 0.4 to 0.8 seconds |
| After ending it (a lifetime of 0) | Times out again |

| Check | Result |
| --- | --- |
| T8-a | Pass over IPv6. Not possible over IPv4 on this home. |
| T8-b | Pass over IPv6: over a minute, no stall, as the maintainer saw it. |
| T8-c | **Fail:** "unknown" in place of "your provider shares the address". The hotspot run was not done. |
| T8-d | Not run with UPnP switched off. With the router's answer blocked by a firewall, `net` printed its message and went on. |
| T8-e | Pass: a wrong record was put right after 30 seconds. |
| T8-f | Pass: the one-time link said PASS on mobile data and "used" after that. The request came from the mobile provider's network, as the server's log shows. |
| T8-g | Pass: the only outside contact while running was Cloudflare, the DNS host. |

Hairpin: not over IPv4, as expected with a shared address. Over IPv6 the same name works at home and outside, because it is the server's own address both times.

**Gaps in the prototype**, found in review and left as they are, because the code is thrown away. The real one must not have them:

- The outside check compares the visitor with one address, the home's IPv4. Over IPv6 every device at home has an address of its own, so a phone on the home Wi-Fi gets a PASS and uses up the link. Compare the network part (the first 64 bits) of IPv6 addresses, or the prefix the home was given.
- `net` opens the router's port before it needs the Cloudflare token, and some early ends leave the port open until the 2 hours are over, without a word. Ask for everything that can fail first, and close the port however the program ends.
- `net` says "port mapping removed" also when the router refused that. Say what the router answered.

**What it means for piece 10**

- By the fallback trigger this would now be a guide only. The four checks above gave the right verdict on this home, run by hand, so they can take the place of the verdict table. Whether that is enough to build outside access in is the maintainer's decision, in #11. If it is, the points below are the design; if not, the fallback is.

- Look for a shared address with the four checks above, not with the router's outside address alone.
- Offer IPv6 when the home has a global address: ask over PCP for an opening, renew it before it ends, and keep the outside name's AAAA record right. IPv4 stays the first choice where the home has an address of its own, because every network can reach it.
- A home that is only open over IPv6 can't be reached from a network without IPv6. Most mobile networks have it; many offices and hotels don't (from memory, not measured). The outside check has to say that, and the Tailscale guide stays for those cases.
- One home and one router model is one sample. Whether other routers open IPv6 ports over PCP is unknown.

## What is ready

- `net` is built. It ran on the home network with `--no-map`, so its own port mapping over UPnP, PCP and NAT-PMP has never been used on a real router.
- `cargo test` covers the verdict table above, including both edges of `100.64.0.0/10`, `172.32.0.1` as public, missing answers, and that every verdict has plain words; the outside-source rule (home's own address, private, CGNAT, link-local, ULA, loopback and IPv4-mapped IPv6 all refused; public IPv4 and IPv6 accepted); the one-time link (wrong token refused, Wi-Fi and looped-back tries do not use it up, a pass from outside does, a second pass is refused); the hairpin answer; parsing the echo reply; and DDNS patching an out-of-date record through a fake Cloudflare API.
- Crates checked on crates.io on 2026-12-17: `instant-acme` 0.8.6, `igd-next` 0.18.0, `crab_nat` 0.8.2 (last release 2026-12-13, covers both PCP and NAT-PMP), `qrcode` 0.15.0, `axum-server` 0.9.2.

## Changes from the research design

- The public address comes from Cloudflare's trace page in place of a separate IP-echo service, so check T8-g ("nothing but the DNS host and the certificate authority was contacted") can pass.
- The hairpin test is run by the server itself as well as by the phone.
- The outside link survives failed tries, so the maintainer can open it on Wi-Fi by mistake and try again on mobile data. That holds over IPv4 only.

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
