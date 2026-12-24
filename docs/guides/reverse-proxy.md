# Behind a reverse proxy

For those who have Caddy, nginx or Traefik already, or want `https://tv.example.com` without a port. The proxy has the certificate and answers on port 443. It passes everything on to the server over plain `http://`.

You don't need `https.name` then. For HTTPS without a proxy, see [HTTPS at home](https.md).

## What you need

- A name for the server that nothing else uses, such as `tv.example.com`, with a DNS record that leads to the proxy.
- A certificate for that name, as two files in PEM form: one with the certificate and those above it, and one with its key. The user the proxy runs as has to be able to read both.
- To be reached from outside: port 443 let through to the proxy on your router.

**Cloudflare is for DNS only.** Set the record to "DNS only", and don't use Cloudflare's proxy or a tunnel for the server. Its [rules](https://www.cloudflare.com/service-specific-terms-application-services/) restrict sending video that way.

## Settings of the server

With the proxy on the same machine, in `rustfin.toml` in the config folder:

```toml
[http]
address = "127.0.0.1"
public_address = "https://tv.example.com"
trusted_proxies = ["127.0.0.1"]
```

Restart the server. If it isn't set up yet, it shows a setup code and `http://127.0.0.1:8420`, which works only on the machine itself. On other devices open `https://tv.example.com` with that code, once the proxy runs.

| Setting | Why |
|---|---|
| `http.trusted_proxies` | The address the proxy comes from. Only such a proxy is believed about who is asking, and whether they came over HTTPS. A visit that asks for exactly the public address counts as HTTPS too |
| `http.public_address` | The address people type, with `https://`, and with the port if it isn't 443. Invites and reset links start with it, and the set-up page opens at it |
| `http.address` | Nobody gets around the proxy then, and `http://` with the machine's address and port 8420 stops working at home. So does [HTTPS without the proxy](https.md) on port 8421. Leave the line out if you want to keep them |

With the proxy on another machine, put that machine's address in `trusted_proxies`, leave `http.address` out, and put the server's address in place of `127.0.0.1` in the proxy's configuration below. Between the two machines nothing is encrypted then.

**Never let a port of your router through to port 8420.** Passwords would go over the internet unencrypted. The warning about that, `outside_without_https`, stays away when a visit asks for the public address.

If you don't know which address the proxy comes from, open the server through it: the log names a proxy that isn't on the list.

## Caddy

You need Caddy 2.11.6 or newer: `caddy version` shows yours. An older one refuses the whole file, and your other sites with it. Ubuntu 24.04's own package is too old, so [install it from Caddy](https://caddyserver.com/docs/install).

`/etc/caddy/Caddyfile`:

```caddyfile
{
	# A film that is paused for longer than a minute goes on.
	servers {
		timeouts {
			write_idle 1h
		}
	}
	# These addresses let anyone play a film for a while, so they stay out of the logs.
	log {
		format filter {
			request>uri regexp ^/s/[^/]+ /s/-
		}
	}
}

tv.example.com {
	tls /etc/ssl/tv.example.com.pem /etc/ssl/tv.example.com.key
	reverse_proxy 127.0.0.1:8420
}
```

If you have a Caddyfile already, the first block, the one without a name, has to stay at the very top. If there is such a block, put these lines into it: a second one stops Caddy from starting.

If a site has a `log` of its own, put the same `format filter` lines into that one. Otherwise it shows these addresses.

Caddy's service runs as the user `caddy`, who has to be able to read the key:

```bash
sudo chgrp caddy /etc/ssl/tv.example.com.key
sudo chmod 640 /etc/ssl/tv.example.com.key
```

Then `sudo systemctl reload caddy`.

Without the `tls` line Caddy [gets a certificate itself](https://caddyserver.com/docs/automatic-https). That was not tried here.

## nginx

`/etc/nginx/conf.d/rustfin.conf`:

```nginx
server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name tv.example.com;
    ssl_certificate /etc/ssl/tv.example.com.pem;
    ssl_certificate_key /etc/ssl/tv.example.com.key;

    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;
    # A film that is paused for longer than a minute goes on.
    proxy_read_timeout 1h;
    send_timeout 1h;

    location / {
        proxy_pass http://127.0.0.1:8420;
    }
    # These addresses let anyone play a film for a while, so they stay out of the logs.
    location /s/ {
        access_log off;
        error_log /dev/null;
        proxy_pass http://127.0.0.1:8420;
    }
}
```

From nginx 1.25.1 on, `http2` in the `listen` lines is old: write `http2 on;` on a line of its own.

Then `sudo nginx -t`, which checks the file, and `sudo systemctl reload nginx`.

## Traefik

`/etc/traefik/traefik.yml`:

```yaml
entryPoints:
  websecure:
    address: ":443"
providers:
  file:
    filename: /etc/traefik/rustfin.yml
```

`/etc/traefik/rustfin.yml`:

```yaml
http:
  routers:
    rustfin:
      rule: Host(`tv.example.com`)
      entryPoints: [websecure]
      service: rustfin
      tls: {}
      # These addresses let anyone play a film for a while, so they stay out of the logs.
      observability:
        accessLogs: false
  services:
    rustfin:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8420
tls:
  certificates:
    - certFile: /etc/ssl/tv.example.com.pem
      keyFile: /etc/ssl/tv.example.com.key
```

If you have a `traefik.yml` already, keep it and add what is missing:

- If it has an entry point for port 443, put its name in place of `websecure` in `rustfin.yml`.
- If it has a file provider with a `directory`, put `rustfin.yml` in that folder.

Restart Traefik after a change to `traefik.yml`. It takes a change to `rustfin.yml` by itself.

## When the certificate is renewed

None of the three notices new certificate files by itself: they go on with the old one until it ends. Have the tool that renews the certificate run this each time:

| Proxy | Command |
|---|---|
| Caddy | `sudo systemctl reload caddy`. Without the service: `caddy reload --config /etc/caddy/Caddyfile --force`. Without `--force` nothing happens |
| nginx | `sudo systemctl reload nginx` |
| Traefik | `sudo touch /etc/traefik/rustfin.yml` |

A film that is playing goes on. For Caddy, a tool that makes a new key file has to set its group and rights again first.

## What has to be right

With the configurations above all of this is so.

| What | What the proxy does | Otherwise |
|---|---|---|
| Who is asking | Sends `X-Forwarded-For` with the address it sees. What a visitor claims in that header doesn't count | Nobody counts as home, so nobody can set the server up. Everyone shares their wrong password tries, and the activity shows the proxy's address. No warning says so |
| HTTPS | Sends `X-Forwarded-Proto: https` | If `http.public_address` is missing too, the server takes the visit for plain `http://`: the sign-in cookie isn't marked `Secure`, and admins see the warning `outside_without_https` |
| The name | Passes the `Host` header on | If `http.public_address` is missing too, changes from some browsers are refused with 403 |
| Live updates | Passes each piece on at once, and doesn't end a connection that sends something every 15 seconds | Pages don't notice changes, or connect again and again |
| Films | Passes on `Range` headers, and doesn't end a connection because nobody reads for a while | Jumping in a film doesn't work, or a film stops after a pause |

**Never leave out both the forwarding headers and `trusted_proxies`.** The server then sees only the proxy, and takes everyone from outside for someone at home. Nothing warns you about that either.

Check it once from outside your home, for example with a phone on mobile data: `https://tv.example.com/v1/setup` has to say `"refused":"outside"` as long as the server isn't set up. After that, `GET /v1/activity` shows from which address you signed in.

- **Nothing large is sent to the server.** It takes at most 1 MiB in one request, and so does nginx unless you change it. A backup to restore isn't uploaded: you put it in the backups folder.
- **Setting up at home.** When a device at home opens the name, some routers show their own address in place of the device's. If it is the router's address at home, the server can't tell whether you are at home: run `rustfin setup-code` on its machine, which lets you in for 15 minutes. If it is the router's public address, you count as outside, and the code doesn't change that. Then do one of these:
  - Leave `http.address` out until the server is set up, and open `http://192.168.1.10:8420` at home, with your server's address.
  - Run `rustfin setup-code`, and open `http://127.0.0.1:8420` in a browser on the server's own machine.
- **Plain `http://`.** Caddy sends visitors on from `http://` to `https://` by itself. The configurations for nginx and Traefik don't answer there.

## In Docker

This part follows from how the server works, and was not tried with these proxies.

With the proxy outside Docker, on the same machine:

- Leave `http.address` out. Let only that machine reach the port instead: `-p 127.0.0.1:8420:8420`. **Don't trust Docker's address while others can reach the port**: a visitor over IPv6 can come from the same address, and would be believed.
- The proxy then comes from Docker's address, such as `172.17.0.1`. The log names it when you open the server through the proxy. Put it in `trusted_proxies`.

**A proxy that runs in a container itself isn't covered here yet.** The configurations above don't work there as they are: `127.0.0.1` is then the proxy's own container.

## How this was checked

On 2026-12-23, with Caddy 2.11.9, nginx 1.24.0 (Ubuntu's package) and Traefik 3.8.3, the configurations above word for word, and a certificate of our own. The real server and each proxy ran in a closed-off network on Linux, with a device at home and a visitor from outside, both `curl`. Through each proxy:

- The page and its script open, over HTTP/1.1 and HTTP/2.
- Setting up is refused from outside, also with a made-up `X-Forwarded-For`, and works at home. Port 8420 can't be reached from outside.
- Signing in gives a cookie marked `Secure`, and a change with it is accepted. The activity shows both visitors' own addresses.
- An invite link starts with the public address.
- Live updates begin at once and were still open after 200 seconds, longer than the 60 seconds after which nginx ends a silent connection. Nothing was shortened.
- A part of a film, a whole one at a slow pace for 2 minutes, and one that was paused for 90 seconds.
- A request of exactly 1 MiB is taken, and one byte more is refused.
- With the server switched off, no address with a video pass is in the proxy's log.

Also tried:

- Each proxy on another machine at home, and nginx without each of the headers.
- New certificate files, and a download that was open during the reload. Instead of `systemctl`, the commands behind it ran.
- Caddy as a user of its own, with the key readable only by root and with the rights above. A site with a `log` of its own. Caddy 2.11.6 accepts the file, also with another site and other global lines in it, and 2.11.4 refuses it.
- A `traefik.yml` with an entry point and a folder of its own, and its access log on.
- Setting up from both addresses of the router, and both ways out.

Not tried: a real router, a browser or player, HTTP/3, which Caddy offers by itself, and certificates that a proxy gets itself.
