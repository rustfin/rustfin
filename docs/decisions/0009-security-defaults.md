# 0009: Security defaults

- Status: decided
- Date: 2026-12-21
- Spec: #11

## Context

The [spec](https://github.com/rustfin/rustfin/issues/11) states the security rules for stage 1. This file records why each number was chosen and the traps that would break it. The spec wins over this file. How the rules behave together is modelled in [docs/flows](../flows/README.md).

"Judgement" means no source gives the number: we chose it. Source links are for the fact beside them, not proof that our number is right.

## Decision

### Numbers

| What | Value | Reason | Basis |
|---|---|---|---|
| Ports | 8420 `http://`, 8421 HTTPS, both changeable | Fixed defaults for the image and guides | judgement |
| Admin password | At least 15 characters, `zxcvbn` score 3 | No second factor exists | 15: [NIST 800-63B](https://pages.nist.gov/800-63-4/sp800-63b.html), [OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html). Score: judgement |
| Other passwords | At least 8, score 2 | The account can only watch, and is typed on a TV | judgement, below NIST's 15 |
| PIN | 4 to 8 digits, admins at least 6 | Quick on a TV; a PIN never signs anyone in | judgement |
| PIN wrong tries | 5 free, waits up to 15 minutes, off after 100 in a row | A child can delay a grown-up, never lock them out | 100 is [NIST's](https://pages.nist.gov/800-63-4/sp800-63b.html) cap; rest judgement |
| Password wrong tries | 5 free per account and network, waits 5 seconds up to 15 minutes. After 50 in an hour on one account, networks where it is not signed in share one try a minute | Slows guessing without letting a stranger lock out the owner ([OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html)) | judgement |
| Password hash | Argon2id, 19 MiB, at most 2 at once | [OWASP's minimum](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html); memory target in [0007](0007-target-numbers.md) | 2 at once: judgement |
| Session | Ends after 90 days unused, or 1 year | Monthly typing on a TV pushes people to weak passwords | judgement, longer than NIST |
| Password again | If not typed on this device in 15 minutes | A PIN or a borrowed device must not reach security settings | judgement |
| Profile back to picker | 4 hours unused | A child should not find a grown-up's profile open | judgement |
| Setup code | 16 characters (80 bits) | Too long to guess | judgement |
| Wrong setup codes | 10 a minute per network, 60 a minute in total | The length is what protects; this keeps a flood small. A refused try isn't counted, so each wait is a minute at most, and `rustfin recover-admin` has no limit | judgement |
| Wrong links | The same limit for wrong invites, reset links and outside checks. The right one never waits | 32 random bytes can't be guessed, and nobody should keep people out by sending wrong ones through the same proxy | judgement |
| Setup opened by `rustfin setup-code` | 15 minutes, only for "not sure" | Long enough to walk to the browser. Never for a visitor known to be outside | judgement |
| Restore confirm step | 15 minutes, then setup reopens | An abandoned restore must not hold setup | judgement |
| Links | Invite 7 days, reset 24 hours, outside check 30 minutes | A week to accept; a reset is more sensitive; a check is done with the phone in hand | 24 h: NIST's limit for an emailed code. The rest: judgement |
| Video pass | Ends after 2 hours of silence or 24 hours | A film with a dinner break must survive | judgement |
| Update check | Once a day | Often enough to hear of a security release | judgement |
| Longest wait for GitHub | 30 seconds for the whole answer | An answer that trickles in must not hold the job for ever | judgement |
| Largest answer from GitHub | 16 MiB, counted while reading | 160 KB for each of 100 releases. 100 releases of one project with many files each were 5 MB (2026-12-22) | judgement |
| Releases read | The newest 100, betas included | One page of GitHub's list, so one request a day, and more only after a failure | judgement |
| Redirects from GitHub | 3, to `https://` only | GitHub sends one when a project gets another name | judgement |
| Longest version number | 64 characters | It is shown to admins and goes in the log | judgement |
| "The update check fails" | After 7 days without a usable answer. They start again after more than 25 hours without a try, as when the server was off | Shorter would warn about an outage that goes away by itself | judgement |
| "Someone came from outside without HTTPS" | For 7 days, saved once an hour at most | Long enough to be seen by an admin who looks once a week. A flood of visits must not become a flood of writes | judgement |
| Browsers use only HTTPS | 30 days after the last visit, for the server's own names alone (`https.name` and the second one of outside access), and only told over the server's own HTTPS port | It covers [every port on that name](https://www.rfc-editor.org/rfc/rfc6797#section-8.3), so longer or wider would break an owner's other sites | judgement |
| Certificate renewed | When Let's Encrypt says so ([ARI](https://www.rfc-editor.org/rfc/rfc9773.html), asked every 6 hours at most), or after 2/3 of its life | Works with any lifetime | 2/3: judgement |
| "The certificate ends soon" | Less than 1/5 of its life, or 14 days | Renewal has failed for weeks by then, or for days with a short life | judgement |
| Outside access looked after | Every 5 minutes | A new address, a router that restarted, or a certificate that ended is noticed soon enough | judgement |
| An opening on the router | 1 hour, renewed at each look | Ends by itself soon after a crash, and outlasts a router that is silent for some looks. A router that only knows openings without an end is never asked for one, and one that opens the port for longer than asked, or for less than 10 minutes, has to close it again | judgement |
| Something the server doesn't know may be open | For 1 hour after it couldn't read its file about the router | Nothing is asked for that lasts longer, and what a router gives for longer is closed at once | judgement |
| Asking for a port again to learn whose it is | For 2 minutes, and only when ours lasts longer anyway | The shortest that routers take. One that forgot ours opens it then | judgement |
| Asking for the home's address in an outside check | At each try, 3 seconds at most | The provider can change it at any moment, and the page waits 5 seconds for one try | judgement |
| A router's "it isn't open" doesn't count yet | 1 minute after a request to open over UPnP without a clear answer | A slow router can still carry that out. The next look closes it again | judgement |
| Trying IPv4 again while IPv6 is in use | Once an hour | More networks can use it, and a router that refused rarely changes its mind | judgement |
| Closing the port at a stop | 8 seconds at most, beside everything else | Docker ends a container after 10 | judgement |
| Waiting for public DNS to show the proof | 2 minutes, then on without | Let's Encrypt asks the domain's own servers, and public DNS can remember that there was nothing | judgement |
| "The name isn't found at home" | An hour after the record was made or changed | Until then another answer can still be remembered | judgement |
| Self-check | Every hour, at every start, and after each look for updates | It only reads a few rows | judgement |

Argon2id measured on a 16-thread x86-64 machine: 13 ms at 19 MiB, 68 ms for Jellyfin's PBKDF2-SHA512 at 210,000 rounds. Not measured on ARM or a small NAS.

### Rules and why

| Rule | Why |
|---|---|
| Web app uses an HttpOnly, `SameSite=Strict` cookie; everything else `Authorization: Bearer`, never in a URL | Scripts cannot read the cookie; URLs get logged ([RFC 6750 2.3](https://www.rfc-editor.org/rfc/rfc6750#section-2.3)) |
| A change sent with the cookie is accepted only from our own pages | Stops forged requests (`tower_http::csrf::CsrfLayer`) |
| Trusted websites list is empty by default, exact addresses only | A listed site still needs a token |
| Sessions, API keys and links stored only as hashes | A leaked database gives no usable token |
| Secrets in links go after `#` | Browsers never send that part |
| Opening an invite or a reset link uses nothing up | Previews and mail scanners open links ([Slack](https://api.slack.com/robots), [report](https://community.ibm.com/community/user/blogs/akshat-rastogi/2025/06/20/safe-links-and-one-time-tokens-in-v10010)) |
| The outside check passes only for an address that can't be at home | It must not say that outside access works when nobody tried it. So the home's public IPv4 address and its IPv6 /64 count as home. The rest of its /48, which can be a guest network or a neighbour, `100.64.0.0/10`, an IPv4 address that the home shares, the address that the home had before its last change (an older connection still shows it), every IPv4 address while the server can't learn the home's own, and every IPv6 address while its machine has no public one count as not sure. It asks for that at each try, but never for a link that doesn't work: a stranger must not make it send requests |
| Links are built from the configured address, never the request's | A forged `Host` would redirect the secret ([OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html)) |
| Wrong tries counted per account and network, never per address alone | Behind a proxy or Docker everyone can share one address |
| Not sure means not home: default gateway, unlisted forwarded header | See the Docker trap below. Read forwarded addresses only from trusted proxies ([MDN](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/X-Forwarded-For)) |
| Tailscale's range is home only when listed | Providers use the [same range](https://www.rfc-editor.org/rfc/rfc6598) for shared addresses |
| Setup page answers only at an IP address, `localhost`, the public address or the server's own names: `https.name` and, with outside access, the second one | A DNS rebinding attack needs a name |
| The update check sends no version and no ID, and its address is not a setting | GitHub needs neither. Whoever may change settings could otherwise point the server at any address |
| Of a release only the version, the dates and two marks are kept | Notes, names and links are text from elsewhere, and admins would trust it |
| A visitor whose place isn't sure never causes the warning about HTTPS | In Docker that is often someone at home, and a wrong warning teaches people to ignore all of them |
| Backups hold no sessions, passes, links, TLS keys, DNS token or provider keys | Backups end up on shares and cloud drives; a DNS token gives away the domain |
| A backup file is treated as hostile; FFmpeg path never comes from it or `/v1` | A path to a program runs any program |
| FFmpeg gets a film as an open file, never as a path, and reads only the formats that films come in | By the time it starts, the path can lead elsewhere. A "film" can be a playlist that names any file on the machine |
| The addresses of Let's Encrypt and public DNS are not settings, and there is no address for the DNS host | Whoever may change settings could otherwise send the token elsewhere. A token is saved with its DNS host, never goes to another one, and doesn't count without it |
| The server removes only DNS records that are exactly as it made them, at the DNS host where it made them, and writes them down before it makes them | A domain has other things on it, and a crash must not make it forget. One that was edited, or that another server made, can be what the owner wants. So can one that was gone or refused, and then turns up |
| Of what the DNS host answers, only the status and, from JSON, the code are kept | Its words can repeat the token, in a form that no search finds |
| No first certificate while the name is taken | It would be for a name that doesn't lead here, and each try counts for the limits of Let's Encrypt |
| A restart doesn't end the wait after a failed try for a certificate | Restarts in a row would use up those limits. A new token does end it, and so do other settings for HTTPS, because the failure says nothing about those: the wish for a run is saved, so an older run that fails later can't undo it |
| A certificate for every name beside the server's | The public list of certificates would give the server away |
| Outside access is off until the owner switches it on, and opens only the HTTPS port | The sign-in page is then open to anyone |
| Nothing is opened before setup is finished, the certificate counts and the DNS host has our records | A server without an admin, or one that sends passwords in the clear, must not be on the internet |
| What the server asks the router for is on disk before it asks | A crash must not leave a port open that nobody knows |
| With a token, a port is only opened when the DNS host has our records. If it is silent after a start and the name led outside before, what it had then counts | The token worked for exactly these records, and the name still leads outside. With the port closed nobody could use it, at home either |
| An opening that is over doesn't count as one in use | To open it again takes all that has to be true for a new one |
| A port is called closed only when the router says so or its time is over, and one that another device has by now is left alone | People act on what they read, and many routers let anyone close anything |
| Whether the home shares its address is never decided from the router's word alone | A router can name an address that isn't the home's, and the port would lead nowhere |
| Cloudflare for DNS only, never proxying video | Its rules restrict that |

## Traps

Tested means run in Chromium 160, Firefox 162, WebKit 27.2 (Playwright 1.66.0) or glibc 2.39, on one computer with no containers or real devices.

### Memory (tested)

- glibc keeps each thread's 19 MiB after Argon2: 21 MiB after one thread, 154 after eight.
- Fixing the threshold at 1 MiB through `MALLOC_MMAP_THRESHOLD_` brought it back to 2 MiB.
- In the program, call `mallopt(M_MMAP_THRESHOLD, ...)` once at start ([mallopt(3)](https://man7.org/linux/man-pages/man3/mallopt.3.html)). The server does this. Measured (2026-12-21, `cargo test` on x86-64): 32 MiB after the first sign-in and 36 MiB after 20 more, against 73 MiB without the call. Recheck with another allocator.
- `zxcvbn` keeps 8 MiB after the first check.

### Cookies and requests (tested)

- On plain `http://` at a home address, browsers drop `Secure` and `__Host-` cookies: mark the cookie `Secure` only over HTTPS.
- Cookies ignore ports: another app at the same address receives ours ([spec 8.5](https://www.ietf.org/archive/id/draft-ietf-httpbis-rfc6265bis-22.txt)). CSRF checks stop forged requests, not reading. Recommend a hostname for Rustfin alone.
- On plain HTTP, browsers send no `Sec-Fetch-Site`; only `Origin` against `Host` protects.
- A proxy that rewrites `Host` over plain HTTP gets 403 on our own page: add the public address with `add_trusted_origin` and name the fix in the error.
- `capacitor://localhost` and `null` cannot be added as trusted origins. When `Authorization` is present, drop `Cookie`, `Origin` and `Sec-Fetch-Site` before the CSRF layer.
- `Referrer-Policy: no-referrer` turns `Origin` into `null` for form posts, and for `mode: "same-origin"` requests in Firefox and WebKit. Use `Referrer-Policy: same-origin`.

### Page security policy (tested)

- SvelteKit's start page has an inline script; `csp: { mode: "hash" }` puts its hash in a `<meta>` tag.
- A server header with `default-src 'self'` as well stops the app from starting: both policies must allow a thing and the header lacks the hash. Keep the header to `frame-ancestors 'none'; object-src 'none'` (`frame-ancestors` only works as a header).
- A fixed `style="..."` in a Svelte file is silently ignored in Firefox. Use classes or `style:`.
- Subtitles (JASSUB) need `'wasm-unsafe-eval'`; hls.js needs `worker-src blob:` and `media-src blob:`.

### Docker and visitor addresses

`docker/smoke.sh` checks the first rows on every build, on GitHub's Ubuntu runners with Docker 28.0.4 (ARM) and 29.4.2 (Intel/AMD). "Another machine" is a network namespace with public addresses. The program listens on `::`, the port is published with `-p`.

| Route in | Default network | Network with IPv6 | So the address is |
|---|---|---|---|
| IPv4, another machine | outside | outside | The real one |
| IPv4, the Docker machine at its own address | home | home | The real one |
| IPv4, the Docker machine's `127.0.0.1` | not sure | not sure | The gateway |
| IPv6, the Docker machine's `::1` | not sure | not sure | The gateway |
| IPv6, another machine | **not sure** | outside | The gateway on the default network ([Docker](https://docs.docker.com/engine/network/port-publishing/)), the real one with IPv6 |

After `rustfin setup-code`, "not sure" gets in for 15 minutes and "outside" still doesn't. On the default network that lets in anyone who reaches the port over IPv6, with only the code in their way.

From docs, not run: [rootless Docker](https://docs.docker.com/engine/security/rootless/troubleshoot/) doesn't pass the address on by default. Host networking shows the real one: `docker/smoke.sh` checks that over IPv4.

So "private address means home" would open the setup page to the IPv6 internet. A proxy that adds no header and rewrites `Host` to an address still looks home ([the model breaks here](../flows/links-setup/README.md)); the setup code still protects the claim.

### The setup code on the console

- It goes to standard output, the log to standard error. `docker logs` mixes the two, so with `log.format = "json"` the console lines are JSON objects with the log's own fields. A reader of JSON lines goes on working.
- Docker and systemd keep the console too. So the code is in what they saved, but it is dead once there is an admin.
- Docker's own layer shows as `overlay`: that is how the server knows that no volume is attached. Docker set to keep containers on btrfs or zfs looks like a normal disk, so there the warning is missing.

### Logs

- `tower-http`'s trace layer logs full addresses by default: replace the span, log the route pattern.
- Owners' proxies will log video pass addresses ([nginx](https://nginx.org/en/docs/http/ngx_http_log_module.html), [Caddy](https://caddyserver.com/docs/caddyfile/directives/log)). Keep passes under `/s/` so a guide can switch logging off there.

### Backups (not tried unless said)

- Use `zip` 9.0.5 or newer. Never `ZipArchive::extract` or `ZipStreamReader`: 2026 [advisories](https://rustsec.org/packages/zip.html), including writing outside the folder. Read each entry and write it to a path we choose.
- Refuse unknown names, `..`, absolute paths, duplicates, links and entries longer than declared. Count real bytes.
- Opening an untrusted database: `trusted_schema=OFF`, `cell_size_check=ON`, `mmap_size=0`, then `integrity_check` ([SQLite](https://sqlite.org/security.html)). Refuse any table, view or trigger our migrations would not make: a planted trigger could add an admin later.
- `synchronous=NORMAL` can [lose a confirmed change on power loss](https://sqlite.org/wal.html), bringing a revoked key back: use `FULL` for access changes.
- `VACUUM INTO` [drops deleted content](https://sqlite.org/lang_vacuum.html), so old secrets do not ride along. An interrupted copy can be broken. Copying this way during parallel writes was tested ([0008](0008-stage-1-tools.md)).
- Write record files as temporary file, `fsync`, rename, `fsync` the folder ([fsync(2)](https://man7.org/linux/man-pages/man2/fsync.2.html)).
- `/config` on a network share is unsafe for [SQLite's write-ahead log](https://www.sqlite.org/wal.html).

## Proposed by research, not in the spec

Use unless a builder finds a reason not to. All judgement except where linked.

| Item | Value |
|---|---|
| Tokens | 32 random bytes, a prefix per kind so logs can be filtered, SHA-256 stored ([OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html) asks for 128 bits or more) |
| Cookie names | `__Host-rustfin` over HTTPS, `rustfin_http` over HTTP |
| Passwords | Normalize new ones to NFC; check a Jellyfin hash against the bytes as typed first. Longest 256 characters, sign-in body 4 KiB. Unknown name: hash against a dummy |
| PINs | Refuse one repeated digit, straight runs and repeated pairs |
| Setup code | Crockford base32 (no I, L, O, U), compared in constant time |
| Headers | `X-Content-Type-Options: nosniff`, `Cross-Origin-Opener-Policy: same-origin`, `Cache-Control: no-store` on API answers |
| Restore limits | 500,000 entries, manifest and settings 1 MiB each, other files 100 MiB, total no more than free space less 1 GiB |

## Why

- The server cannot read stored passwords, so strength is judged when a password is set or used.
- Every rule that protects against a lockout has a way back: the right password clears PIN waits, and `rustfin recover-admin` always ends with a working admin.

## Consequences

- Plain `http://` at home sends passwords and the setup code unencrypted. The docs and the sign-in page say so.
- Whoever can read the backup folder can guess PINs and weak passwords; whoever can change it can become admin at the next restore.
- Unverified: Argon2 time on ARM; rootless Docker, Docker Desktop and Podman addresses; real Safari, TV and Cast devices against the page policy; the Cast script with the policy; JASSUB and hls.js inside a SvelteKit build; whether link-wrapping mail tools keep the part after `#`.
- Source links come from the research notes; only the `zip` advisories were reopened while writing this.
