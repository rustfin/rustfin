# With Tailscale

[Tailscale](https://tailscale.com) connects your own devices, wherever they are, as if they were on one network. Nothing is opened on your router, and it also works when your internet provider shares your address with other homes. Every device that should reach the server needs Tailscale.

**The steps with Tailscale itself have not been tried yet.** They come from its documentation. What the server does with such visits was tried, see "How this was checked".

First [install Tailscale](https://tailscale.com/docs/install) on the server's machine and on your devices, and sign in on each.

There are two ways. You can use both.

## By its Tailscale address

1. On the server's machine, `tailscale ip -4` shows its address, such as `100.101.102.103`.
2. In `rustfin.toml` in the config folder:

   ```toml
   [http]
   home_networks = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"]
   ```

   Restart the server.
3. Open `http://100.101.102.103:8420` on a device with Tailscale. The page has no HTTPS, but Tailscale encrypts everything on the way.

The setting makes devices with a Tailscale address count as home. Then the server can be set up from them, and it doesn't warn with `outside_without_https`. **That holds for everyone in your Tailscale network, and for those you share the machine with.** Internet providers use addresses that start with `100.64.` to `100.127.` too. So if port 8420 can be reached from the internet, leave the setting out, or list only the addresses of your own devices.

Without the setting, only setting the server up doesn't work from there, and the warning shows.

## With HTTPS

`tailscale serve` gives the server a name and a certificate, and passes visits on to it.

1. In Tailscale's admin console, on the page "DNS", turn on "MagicDNS" and "HTTPS Certificates". The names of machines with a certificate, and of your Tailscale network, are then on a [public list](https://tailscale.com/docs/how-to/set-up-https-certificates).
2. On the server's machine:

   ```bash
   sudo tailscale serve --bg 8420
   ```

   It shows the address, such as `https://server.tail1234.ts.net`. It goes on after a restart of the machine.
3. In `rustfin.toml`, with that address:

   ```toml
   [http]
   public_address = "https://server.tail1234.ts.net"
   trusted_proxies = ["127.0.0.1"]
   ```

   Restart the server.
4. Open `https://server.tail1234.ts.net` on a device with Tailscale.

`trusted_proxies` lets the server believe Tailscale about who is asking: without it nobody who comes this way counts as home or outside, and all of them share their wrong tries. Invites and reset links start with `public_address`, so they only open on a device with Tailscale.

To set the server up from a Tailscale device, add the line with `home_networks` from above.

If another program has port 443 already, use another port: `sudo tailscale serve --bg --https=8443 8420`, and put `:8443` at the end of `public_address`.

`tailscale serve status` shows what is on, and `sudo tailscale serve --https=443 off` ends it.

`tailscale funnel` is something else: it opens the server to the whole internet. This guide is not about that.

## Other people

Invite them to your Tailscale network, or [share only this machine](https://tailscale.com/docs/features/sharing) with them. Then make an invite in Rustfin as usual.

## How this was checked

On 2026-12-23 the real server got visits as `tailscale serve` passes them on, with the headers its [source code](https://github.com/tailscale/tailscale/blob/v1.106.6/ipn/ipnlocal/serve.go) shows for version 1.106.6, and visits straight from an address in Tailscale's range. With the settings above:

- Through `serve` the cookie is marked `Secure`, changes are accepted, an invite link starts with the `https://` address, and the activity shows the device's own Tailscale address.
- With `home_networks` such a device can set the server up, and there is no warning. Without it, setup is refused as "outside".

Not tried yet: Tailscale itself, on a real network.
