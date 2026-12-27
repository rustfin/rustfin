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

If the name has a DNS record already, the command shows it and asks. With "yes" the server puts its own in its place once it runs with this name. Until then the record stays. Anything else changes nothing.

Without the command, the same works by hand: set `https.name` in the settings file, with the variable `RUSTFIN_HTTPS__NAME` or through `/v1/settings`. Send the token with `PUT /v1/https/dns-token`, or write the file `secrets/dns-token` in the config folder. It has two lines: the token, and the DNS host it is for, as in `https.dns_host`, such as `cloudflare`. Without the second line the token doesn't count. Only the server's user should be able to read the file. That user has to own the folder `secrets` and all in it, or the server warns you with `secrets_folder`. A token counts only for its own DNS host, so that it never goes to another company. After you change `https.dns_host`, run `rustfin https` again and restart. `/v1` saves a token for the DNS host the server runs with, so there restart first. Whoever sets a name and a token this way accepts the terms of Let's Encrypt too.

### What the server does with it

- It makes one DNS record: the name leads to this machine's IPv4 address at home. When the address changes, it makes a new record within 5 minutes, and then removes the old one. When someone removes the record, it makes it again within about an hour.
- **It changes only records it made itself**, or that you let it take over, and only while they are exactly as they were then. One that someone edited is no longer its own. Nor is one that was gone when the server looked: if you put the same one there yourself, it is yours.
- When any other record leads the name somewhere (A, AAAA or CNAME), the name is taken: the server warns you with `name_taken`, changes nothing there, and gets no first certificate. One that is in use goes on being renewed. A record of yours with exactly the address the server wants is fine, and stays yours.
- It gets a certificate for `*.example.com`, every name beside the server's. The public list of certificates then doesn't show the server's name. For the proof it adds a text record at `_acme-challenge.example.com`, and removes it again.
- It renews the certificate when Let's Encrypt asks for it, or after two thirds of its life. The server goes on meanwhile, and so do films.
- When you take the name out of the settings, its record goes after a restart, as long as there is a token. When you choose another, the old one goes once the new one is there: if the new name is taken, the old one stays.
- After you change `https.dns_host`, the records at the old DNS host stay. Remove them there yourself.

**Moving to another machine:** run `rustfin https` on the new one with the same name, and let it take the record over. The old one then warns until you take the name out of its settings or switch it off. Or first take the name out of the old server's settings and restart that one: its record then goes. Otherwise two servers never change each other's record, and one that finds the other's at the name warns with `name_taken`.

### Other DNS hosts

`https.dns_host` says where the DNS of your domain is: `cloudflare` (the default), `bunny`, `desec`, `digitalocean`, `gandi` or `hetzner`. **Nobody has tried any but Cloudflare yet.** For all but deSEC of the others, the name has to be right below the domain: `tv.example.com`, and not `tv.home.example.com`. deSEC keeps a changed address for up to an hour. deSEC and Gandi save all records of a name and kind together, so one that you add there in the same moment as the server can get lost.

Use Cloudflare for DNS only. The server never switches its proxy on for a record.

## Your own certificate

Set `https.certificate` to the file with the certificate and those above it, and `https.key` to the one with its key, both in PEM form and with full paths. Restart.

Replace the files when you have new ones: they count within the hour, or at once when you start the job `renew the certificate`. If the new ones can't be used, the server goes on with the last good ones and warns you. That is so when the key doesn't fit, when the certificate has ended or hasn't started yet, and when it is not for the name in `https.name`, if you set one.

The DNS is yours to set then, unless you also give the server a name and a token. `rustfin https` does that too, and says that the server goes on using your files, which have to be for the new name. For a certificate from Let's Encrypt, take both settings out and restart. With a name and no token, the server still warns you when this machine's DNS doesn't lead the name to its address at home.

## In Docker

- Attach a folder or volume to `/config`: the certificate and the token are in it.
- Let port 8421 through: `-p 8421:8421`.
- The server can't know the machine's address from inside. Set it: `-e RUSTFIN_HTTPS__HOME_ADDRESS=192.168.1.10`.
- With host networking (`--network host`) you need neither of these two.
- For a certificate of your own, attach its folder too, such as `-v /path/to/files:/own:ro`, and name the files as the container sees them: `-e RUSTFIN_HTTPS__CERTIFICATE=/own/certificate.pem -e RUSTFIN_HTTPS__KEY=/own/key.pem`. The container's user, 1000 unless you set another, has to be able to read them.
- `docker exec -it <container> rustfin https` asks for the name and the token. This one step has not been tried in a container yet.

## Good to know

- **Browsers use only HTTPS for this name from the first visit on**, for 30 days after the last one. That is for the name on every port, so give the server a name that nothing else uses. The second name of [outside access](outside-access.md#the-names) works the same way. Whoever opens the server by another name is not told that, and without a name in the settings nobody is. `http://192.168.1.10:8420`, with your server's address, goes on working at home.
- The token, the key of the certificate and the account at Let's Encrypt are in `secrets` in the config folder. No backup has them. After a restore on a new machine, run `rustfin https` again.
- Whoever has the token can change your domain. If someone may have seen it, take it back at the DNS host.

## When it doesn't work

`GET /v1/https` names each problem and says what to do. After a restart it still has the problems from before, until the server has tried again, unless you changed the token or a setting of HTTPS. `GET /v1/jobs` has more when one of the two jobs failed: `renew the certificate` and `keep the server's name right`. From Let's Encrypt that is what it said. From the DNS host it is only the status and the code of its answer, because the words can repeat your token. A failed job tries again after 1 minute, then waits longer each time: up to an hour for the certificate, and up to 5 minutes for the name.

A restart doesn't shorten the wait for the certificate, because Let's Encrypt limits how often a domain may ask. These do: `rustfin https` with a restart, another setting `https.*` or a new file `dns-token` with a restart, and a token saved through `/v1`, also when a try with the old token still goes on. After any other change, such as removing the record that was in the way, it can take up to an hour. Or start the job yourself: `POST /v1/jobs/renew%20the%20certificate/start`.

| What you see | What it is |
|---|---|
| The problem `name_taken` | There is a DNS record at the name that isn't exactly one the server made. Remove it, or run `rustfin https` to let the server take it over. It can also be the record of another Rustfin server with the same name |
| The problem `no_dns_token`, but there is a token | It is for another DNS host than `https.dns_host`, or its file doesn't say which one it is for. Run `rustfin https` |
| The warning `name_not_found_at_home`, or "server not found" at home only | Many routers block names that lead to an address at home. Look for "DNS rebinding protection" in the router's settings and allow the name, or use another DNS server at home. With [outside access](outside-access.md#the-names) allow the second name too, the one with `-home`. The server looks an hour after it made or changed the record, and at once when the record isn't its own |
| The problem `secrets_folder` | The server can't read or write `secrets` in the config folder. Often a command ran as another user, such as `sudo rustfin https`. Give the folder and all in it to the server's user |
| The browser can't connect | There is no certificate yet, or a firewall on the server's machine blocks port 8421 |
| The browser warns about the certificate | You opened the server by its IP address with `https://`, or by a name the certificate is not for |

## How this was checked

`scripts/check-https.sh` runs the real server in a closed-off network on Linux, with a test certificate authority and a stand-in for Cloudflare. `docker/smoke.sh` tries HTTPS in Docker with certificate files on every build, with `-p` and with host networking, on Intel/AMD and ARM.

On 2026-12-24 the server itself ran with the real Let's Encrypt and Cloudflare, with a token that had only "DNS: Edit" for one zone. It had its certificate 14 seconds after the start, and `curl` trusted it. A wrong token was refused, the record moved with a new name, and without a name nothing was left at Cloudflare. A real phone opened a name of this kind in [trial 2](../trials/02-https-at-home.md), with an early prototype.

Signing in from an iPhone over HTTPS worked (2026-12-26). Not tried yet: renewal weeks later, a container with a token, and a router that blocks the name.
