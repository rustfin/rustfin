# Outside access

Lets people reach your server from outside your home, at the same address: `https://tv.example.com:8421`. The server asks your router to let that one port in, and keeps the server's name leading to your home. No service of ours is in between.

**Anyone on the internet can then reach the sign-in page**, so everyone with an account needs a good password.

You need:

- [HTTPS at home](https.md), working. Outside access uses its name, its port and its certificate.
- An IPv4 address for this machine at home, as in almost every home. With a token for your DNS nothing starts without it, not even over IPv6.
- A router that lets devices open a port (UPnP, PCP or NAT-PMP), or access to its settings to open one yourself.

## Switch it on

1. On the server's machine, as the server's user:

   ```bash
   rustfin outside-access on
   ```

2. Restart the server. It opens the port once setup is finished and HTTPS works. If either comes later, it notices within 5 minutes.
3. Look at how it is:

   ```bash
   rustfin outside-access status
   ```

   It says what is open and how, what the router answered, and what to do when it doesn't work.
4. [Check it on a phone](#check-it-on-a-phone).

`rustfin outside-access off` and a restart close it again.

The setting `https.outside_access`, the variable `RUSTFIN_HTTPS__OUTSIDE_ACCESS` and `/v1/settings` do the same as the command. `GET /v1/outside-access` has what `status` says, for apps and scripts.

## Check it on a phone

```bash
rustfin outside-access check
```

It shows a link, also as a QR code when the window is wide enough. Open that on a phone with Wi-Fi off. The page and the command say whether the phone came from outside, and over IPv4 or IPv6. A try from home doesn't use the link up. It works for 30 minutes, and also for a server behind a [reverse proxy](reverse-proxy.md) that has `http.public_address`.

If it says that the server can't tell where the device is, with Wi-Fi off too, the check can't pass, also when people do get in. The reason can be:

- A reverse proxy that isn't in `http.trusted_proxies`: add it, and restart the server.
- A private network such as Tailscale on the phone. Switch that off for the check.
- Your provider shares your address with other homes, and the phone has the same one.
- The phone's IPv6 address is close to your home's (the same /48), as in a guest network or at a neighbour with the same provider.
- `1.1.1.1` didn't tell the server your home's address within 3 seconds, so it can't tell a visitor over IPv4 from a device at home. The log says so.
- Docker without host networking, for a phone that comes over IPv6.
- The server's machine has no public IPv6 address, for a phone that comes over IPv6, as through a reverse proxy. The server then can't know which addresses are at home.
- The phone's address is the one your home had before its last change. A connection from before the change still shows that one. With Wi-Fi off the phone makes a new one.

## What the server does

- It opens **only the HTTPS port**, never `http://` on port 8420, and only once setup is finished, its certificate counts and, with a token, the DNS host has its records. If the DNS host doesn't answer after a start and the name led outside before, the records from before count.
- It first finds out whether your home has an IPv4 address of its own:

  | Your home's IPv4 address | What it asks the router for |
  |---|---|
  | Its own | The port over IPv4. If the router refuses, over IPv6 |
  | Shared with others, by your provider or a second router | The port over IPv6. Over IPv4 it would lead nowhere |
  | The server can't tell | The port over IPv6, then over IPv4 |

- It looks after this every 5 minutes. An opening lasts for an hour unless it is renewed, so after a crash it ends by itself. Some routers only know openings without an end, and some say yes to an hour and open the port for longer, or for less than 10 minutes, so that it would be closed between two looks. The server never asks for the first, and closes the others again at once. Then it tries the other ways, and if none works, [open the port yourself](#open-the-port-yourself).
- **It can't always see that a router opened the port for longer.** Over UPnP only the router's list of open ports shows it, and not every router has one that tells. There is none for UPnP over IPv6. Then, and after a crash in the moment before the server looked, the port can stay open for longer than an hour when nobody closes it: after a crash, look at the list in the router's settings.
- **It closes the port when it stops.** What the router didn't close, or a crash left open, it closes at the next start, or goes on using. What it opened is in the file `outside-access.json` in the config folder. Leave that alone: it is how the server knows what to close. If it can't read all of that file at a start, something it doesn't know can be open for up to an hour. `status` then says until when.
- When its certificate can't be used any more or your home's address becomes a shared one, it closes the port or changes over by itself.

### The names

| Open over | `tv.example.com` leads to | `tv-home.example.com` |
|---|---|---|
| IPv4 | Your home's public address | The server at home |
| IPv6 | Over IPv6 to the server's public address, over IPv4 to the server at home | Not needed, no record |
| Nothing | The server at home | Not needed, no record |

Not every router lets devices at home use the public address. If the first name doesn't open at home, use the second one. A certificate of your own has to be for both names: `*.example.com` is. If it isn't, `status` says so and leaves the second address out.

With a token for your DNS the server makes these records. Without one, `status` shows them, and you make them yourself.

**Over IPv6, some networks can't get in.** They have no IPv6 yet, as in some offices and hotels.

## Open the port yourself

If your router doesn't open ports for devices, or you don't want it to:

1. Run `rustfin outside-access by-hand`. It shows the port and this machine's addresses.
2. On your router, let TCP port 8421 in to this machine: over IPv4 a port forwarding to its address at home, port 8421. Over IPv6 a firewall rule that allows this port to its IPv6 address.
3. Restart the server.

The server then asks the router for nothing, not even to close what it opened itself before a crash: that ends by itself within the hour. It still finds out your public address, so that the name leads there. It can't see whether the router lets anyone in: [check it on a phone](#check-it-on-a-phone).

**With two routers in a row,** open the port on both: on the first one to the second, on the second one to this machine. It only works when the port is open on every router on the way, and never when your provider shares your address with other homes. The server can't tell these two apart. It takes your word, leads the name to your public address, and `status` says so. If this machine also has an IPv6 address that stays, it uses that one.

Give this machine a fixed address in the router's settings, or the forwarding leads nowhere once it gets another one.

## When it doesn't work

`rustfin outside-access status` says what is wrong in words, and `GET /v1/outside-access` names one of these. All but the first three also give the warning `outside_access_not_working`:

| Problem | What to do |
|---|---|
| `setup_not_finished` | Open the server at home and make the first admin |
| `https_not_working` | The server's log and its warnings (`GET /v1/warnings`) say what is wrong: see [HTTPS at home](https.md#when-it-doesnt-work). If they say nothing, wait a few minutes |
| `dns_not_right` | The port is open, or you opened it, but the DNS records aren't right, so the name may not lead there. The log and the warnings say why, such as a name that is taken: see [HTTPS at home](https.md#when-it-doesnt-work) |
| `needs_host_network` | In Docker: see below |
| `not_listening` | `http.address` is set to an address that the router can't lead to. Take it out of the settings |
| `no_router` | This machine has no internet connection through a router, or a VPN on it takes everything that goes to the internet |
| `shared_address` | Only with `on`. Your provider or a second router has your IPv4 address, and there is no IPv6 address that stays. Ask your provider for an IPv4 address of your own (some call it "public" or "static") or for IPv6. If the second router is yours, put it in bridge mode, so that only one of them does the routing. **If your router passes every port on to one device (DMZ, exposed host), the server sees the same thing:** switch that off, and open only port 8421 |
| `router_refused` | Switch on UPnP or PCP in the router, or open the port yourself. `status` shows what the router answered, or that it opens a port for too long or too short a time |

If none of it helps, a [reverse proxy](reverse-proxy.md) on a machine elsewhere or a private network such as [Tailscale](tailscale.md) works without an open port.

When `status` says that the port is open and still nobody gets in:

- **The machine's own firewall** can block port 8421. Allow it there.
- The DNS record can be the trouble: look at `GET /v1/https` too. Other DNS servers remember an old address for some minutes.
- The machine got a new address at home. The router can keep the port for the old one for up to an hour. Give the machine a fixed address in the router's settings.

When `status` says that the router **may still let the port in**, or that the server **couldn't read all that it noted** about your router, it also says until when: an hour at most, and then it is over by itself. It is longer only when the router opened the port for longer than asked and refused to take that back. To close it sooner, look at the list of open ports in the router's settings, often under UPnP, and remove it there. The server calls its own "Rustfin", but not every router shows that name. Restarting the router clears it on most.

Right after a router was slow or gave an unclear answer, `status` says the same for some minutes: the server waits to see that nothing opens late.

## In Docker

Asking the router needs host networking: `--network host`. In a network of its own the container can't, and says `needs_host_network`. `by-hand` works there too: let port 8421 through with `-p 8421:8421`, and set `https.home_address` to the machine's address at home.

Tried with real containers: in a network of its own `on` says `needs_host_network` and opens nothing, `by-hand` works there and with host networking, and with host networking the server doesn't ask for it. **Not tried:** `on` with host networking and a real router.

## Who hears of it

While it is on, or by hand, the server asks `https://1.1.1.1/cdn-cgi/trace` (Cloudflare) every 5 minutes which address it comes from. For an outside check it asks each time a device that may be outside opens the link over IPv4. The request says nothing about you or your server. Your DNS host gets your public address, and anyone who knows the name can look it up there.

## How this was checked

`scripts/made-up-home.sh` runs the real server in made-up home networks on Linux, with miniupnpd, the program many real routers use: an address of its own, a shared one with and without IPv6, routers that refuse, are silent, slow or unclear, restart, lose answers, only open ports without an end, open them for longer than asked or don't say whose port it is, a DNS host that is silent, the outside check, a stop at a bad moment, and a server that is killed.

**In one real home** (2026-12-26), where the provider shares the IPv4 address with other homes, the router opened the port over IPv6 (PCP) at the first try. `check` passed on an iPhone on mobile data, and signing in worked there. From a server elsewhere ports 22, 443 and 8420 stayed closed, and after `off` and a restart 8421 was closed too.

**On other routers nothing is proven.** The IPv4 port has only run in the made-up network. If yours works or doesn't, tell us.
