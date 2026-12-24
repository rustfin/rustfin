# HTTPS at home

Gives your server a name of its own, such as `https://tv.example.com:8421`, and a certificate that browsers, phones and TVs trust. Nothing is opened on your router, and nobody outside your home has to reach the server for it.

You need one of these:

- **A domain, and a token for its DNS.** The server does the rest. This is the way below.
- **A name and certificate files of your own.** See "Your own certificate".

## With a token

1. Choose a name below your domain, such as `tv.example.com`. It must be free: no DNS record has it yet.
2. At your DNS host, make a token that may read and change the DNS records of this one domain, and nothing else. At Cloudflare that is an API token with the permission "DNS: Edit" for this zone. If the command then finds no domain for the token, add "Zone: Read" for the same zone.
3. On the server's machine, as the server's user:

   ```bash
   rustfin https
   ```

   It asks for the name and the token, tries both, and saves them. Going on accepts the [terms of Let's Encrypt](https://letsencrypt.org/repository/).
4. Restart the server. Within a few minutes it has a certificate. `GET /v1/https` shows how far it is, and `GET /v1/warnings` what is wrong.
5. Open `https://tv.example.com:8421`.

If the name has a DNS record already, the command shows it and asks. With "yes" the server replaces it after the restart, and changes it from then on. Until then the record stays. Anything else changes nothing.

Without the command, the same works by hand: set `https.name` in the settings file, with the variable `RUSTFIN_HTTPS__NAME` or through `/v1/settings`. Send the token with `PUT /v1/https/dns-token`, or put it alone in the file `secrets/dns-token` in the config folder. Only the server's user should be able to read the file. That user has to own the folder `secrets` and all in it, or the server warns you with `secrets_folder`. A token saved by the command or through `/v1` counts only for the DNS host that was set then: after you change `https.dns_host`, save one for the new host. Whoever sets a name and a token this way accepts the terms of Let's Encrypt too.

### What the server does with it

- It makes one DNS record: the name leads to this machine's IPv4 address at home. It puts that right when the address changes, within 5 minutes, or when someone edits it, within about an hour.
- **It changes only records it made itself**, or that you let it take over. When the name is taken, it says so and stops there.
- It gets a certificate for `*.example.com`, every name beside the server's. The public list of certificates then doesn't show the server's name. For the proof it adds a text record at `_acme-challenge.example.com`, and removes it again.
- It renews the certificate when Let's Encrypt asks for it, or after two thirds of its life. The server goes on meanwhile, and so do films.
- When you take the name out of the settings or choose another, the old record goes after a restart, as long as there is a token.

**Moving to another machine:** take the name out of the old server's settings and restart it, or switch that server off, before you set up the new one. Two servers with the same name each put the record right for themselves, so the name goes back and forth between them, and neither warns you.

### Other DNS hosts

`https.dns_host` says where the DNS of your domain is: `cloudflare` (the default), `bunny`, `desec`, `digitalocean`, `gandi` or `hetzner`. **Nobody has tried any but Cloudflare yet.** For all but deSEC of the others, the name has to be right below the domain: `tv.example.com`, and not `tv.home.example.com`. deSEC keeps a changed address for up to an hour.

Use Cloudflare for DNS only. The server never switches its proxy on for a record.

## Your own certificate

Set `https.certificate` to the file with the certificate and those above it, and `https.key` to the one with its key, both in PEM form and with full paths. Restart.

Replace the files when you have new ones: they count within the hour, or at once when you start the job `renew the certificate`. If the new ones can't be used, the server goes on with the last good ones and warns you. That is so when the key doesn't fit, when the certificate has ended or doesn't count yet, and when it is not for the name in `https.name`, if you set one.

The DNS is yours to set then, unless you also give the server a name and a token. With a name and no token, the server still warns you when this machine's DNS doesn't lead the name to its address at home.

## In Docker

- Attach a folder or volume to `/config`: the certificate and the token are in it.
- Let port 8421 through: `-p 8421:8421`.
- The server can't know the machine's address from inside. Set it: `-e RUSTFIN_HTTPS__HOME_ADDRESS=192.168.1.10`.
- With host networking (`--network host`) you need neither of these two.
- For a certificate of your own, attach its folder too, such as `-v /path/to/files:/own:ro`, and name the files as the container sees them: `-e RUSTFIN_HTTPS__CERTIFICATE=/own/certificate.pem -e RUSTFIN_HTTPS__KEY=/own/key.pem`. The container's user, 1000 unless you set another, has to be able to read them.
- `docker exec -it <container> rustfin https` asks for the name and the token. This one step has not been tried in a container yet.

## Good to know

- **Browsers use only HTTPS for this name from the first visit on**, for 30 days after the last one. That is for the name on every port, so give the server a name that nothing else uses. `http://192.168.1.10:8420`, with your server's address, goes on working at home.
- The token, the key of the certificate and the account at Let's Encrypt are in `secrets` in the config folder. No backup has them. After a restore on a new machine, run `rustfin https` again.
- Whoever has the token can change your domain. If someone may have seen it, take it back at the DNS host.

## When it doesn't work

`GET /v1/https` names each problem and says what to do. `GET /v1/jobs` has what others answered when one of the two jobs failed: `renew the certificate` and `keep the server's name right`. A failed job tries again after 1 minute, then waits longer each time: up to an hour for the certificate, and up to 5 minutes for the name.

| What you see | What it is |
|---|---|
| The warning `name_not_found_at_home`, or "server not found" at home only | Many routers block names that lead to an address at home. Look for "DNS rebinding protection" in the router's settings and allow the name, or use another DNS server at home. The server looks an hour after it made or changed the record, and at once when the record isn't its own |
| The problem `secrets_folder` | The server can't read or write `secrets` in the config folder. Often a command ran as another user, such as `sudo rustfin https`. Give the folder and all in it to the server's user |
| The browser can't connect | There is no certificate yet, or a firewall on the server's machine blocks port 8421 |
| The browser warns about the certificate | You opened the server by its IP address with `https://`, or by a name the certificate is not for |

## How this was checked

`scripts/check-https.sh` runs the real server in a closed-off network on Linux, with a test certificate authority and a stand-in for Cloudflare. A real phone opened a name of this kind in [trial 2](../trials/02-https-at-home.md), with an early prototype. That one also got a certificate from the real Let's Encrypt with a real Cloudflare token that had only "DNS: Edit" for one zone, and it looked the zone up the same way. `docker/smoke.sh` tries HTTPS in Docker with certificate files on every build, with `-p` and with host networking, on Intel/AMD and ARM. Not tried yet: the server itself with the real Let's Encrypt and Cloudflare, a container with a token, and a router that blocks the name.
