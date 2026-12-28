# 0008: Stage 1 tools

- Status: decided
- Date: 2026-12-21
- Spec: #11

## Context

Stage 1 builds the server core, the `/v1` app connection, a TypeScript toolkit, a web skeleton, a Docker image and a Linux program. This records each tool and the traps found in research. Versions, licences and dates are from crates.io, npm, PyPI and project pages on 2026-12-21. The spec wins over this file.

How far each was checked:

| Word | Meaning |
|---|---|
| run | Ran in a throwaway probe |
| compiled | Built in a probe, behaviour not exercised |
| not tried | Never built or run |

The server crates in the probe compiled together (Rust 1.100) and passed `cargo deny check` with a copy of this repo's `deny.toml`, except `zxcvbn`, which was run in a separate probe and not checked there. The probe binary was 12.1 MB stripped and used 10 MB idle; it had almost no features, so it is not a forecast.

## Decision

### Server

| Need | Pick | Version, licence, released | Checked | Rejected |
|---|---|---|---|---|
| Web server | [axum](https://crates.io/crates/axum), axum-extra (`cookie`) | 0.8.9 / 0.12.6, MIT, 2026-04-14 | run | |
| Runtime, jobs | [tokio](https://crates.io/crates/tokio) plus one jobs table | 1.55.0, MIT, 2026-12-20 | run | `tokio-cron-scheduler`: keeps its own state, adds nothing |
| HTTPS listener | [axum-server](https://crates.io/crates/axum-server) (`tls-rustls`), [rustls](https://crates.io/crates/rustls) with `aws-lc-rs` | 0.9.2, MIT, 2026-11-11; 0.23.49, Apache-2.0/ISC/MIT, 2026-12-11 | run | `axum::serve`: no TLS. `rustls-acme`: proves a domain over port 443, not DNS |
| Middleware | [tower-http](https://crates.io/crates/tower-http) (`cors`, `csrf`, `timeout`, `catch-panic`) | 0.7.1, MIT, 2026-08-31 | `csrf`, `timeout` run; rest compiled | `axum-helmet`: little used, saves nothing |
| Database | [sqlx](https://crates.io/crates/sqlx) (`sqlite-bundled`, `sqlite-unlock-notify`, `runtime-tokio`, `migrate`, `macros`) | 0.9.1, MIT/Apache-2.0, 2026-11-18; SQLite 3.54.1 inside | run | SQLite's backup API: sqlx has no wrapper |
| Settings | [config](https://crates.io/crates/config) (`toml`) | 0.15.27, MIT/Apache-2.0, 2026-09-30 | run | `figment`: last release 2024-05-17 |
| Command line | [clap](https://crates.io/crates/clap) (`derive`, `env`) | 4.6.10, MIT/Apache-2.0, 2026-11-24 | run | |
| Logs | [tracing](https://crates.io/crates/tracing), tracing-subscriber (`json`) | 0.1.45 / 0.3.24, MIT, 2026-12-14 and -15 | run | tracing-appender 0.2.6: a restart on the same day deletes one file too many, it picks old files by creation time, and it reports its errors on stderr while it holds its lock |
| Changing the settings file | [toml_edit](https://crates.io/crates/toml_edit) | 0.25.22, MIT/Apache-2.0 | run | `toml`: loses comments |
| Secret wrapper | [secrecy](https://crates.io/crates/secrecy) (`serde`) | 0.10.3, Apache-2.0/MIT, 2024-10-09 | run | |
| Password hashing | [argon2](https://crates.io/crates/argon2) | 0.6.0, MIT/Apache-2.0, 2026-08-27 | run | |
| Jellyfin password check | [pbkdf2](https://crates.io/crates/pbkdf2), sha2, subtle | 0.13.0 MIT/Apache-2.0, 2026-04-21; 0.11.3 MIT/Apache-2.0, 2026-11-30; 2.6.1 BSD-3-Clause, 2024-06-24 | run | |
| Weak passwords | [zxcvbn](https://crates.io/crates/zxcvbn) | 3.1.2, MIT, 2026-11-29 | run (separate probe) | Word lists: miss long repeats ([0009](0009-security-defaults.md)) |
| Random tokens | [getrandom](https://crates.io/crates/getrandom), data-encoding | 0.4.4 MIT/Apache-2.0, 2026-12-07; 2.11.1 MIT, 2026-08-03 | run | |
| Proxy address ranges | [ipnet](https://crates.io/crates/ipnet) | 2.12.3, MIT/Apache-2.0, 2026-11-29 | run | `axum-client-ip`: no list of trusted proxies |
| API description | [utoipa](https://crates.io/crates/utoipa), utoipa-axum | 6.0.0 / 0.3.0, MIT/Apache-2.0, 2026-09-22 | run | |
| Web files in the program | [rust-embed](https://crates.io/crates/rust-embed) (`mime-guess`) | 8.14.0, MIT, 2026-11-11 | run | `memory-serve`: one cache rule for all non-HTML files |
| Live updates | Server-Sent Events | no crate beyond axum | run | WebSocket: two-way is not needed, second sign-in path, not in OpenAPI |
| Fuzzing | [Schemathesis](https://pypi.org/project/schemathesis/) (`uvx`), [proptest](https://crates.io/crates/proptest) | 4.36.4 MIT, 2026-12-19; 1.12.0 MIT/Apache-2.0, 2026-10-10 | run | `cargo-fuzz`: needs a nightly compiler |
| Certificates | [instant-acme](https://crates.io/crates/instant-acme) (`aws-lc-rs`, `hyper-rustls`, `rcgen`, `time`, `x509-parser`) | 0.8.6, Apache-2.0, 2026-12-03 | run | |
| Reading a certificate | [x509-parser](https://crates.io/crates/x509-parser) | 0.18, MIT/Apache-2.0 | run | `rustls`: checks the key and the name, but doesn't give the dates |
| Certificates for tests | [rcgen](https://crates.io/crates/rcgen) | 0.14, MIT/Apache-2.0 | run | Files made beforehand: they end one day. It is in the tree already, through `instant-acme` |
| DNS records | [dns-update](https://crates.io/crates/dns-update) (default features off, `aws-lc-rs`) | 0.6.6, Apache-2.0/MIT, 2026-12-13 | run, with a stand-in for Cloudflare | Own Cloudflare client: kept as fallback |
| Router port | [igd-next](https://crates.io/crates/igd-next), then [crab_nat](https://crates.io/crates/crab_nat) | 0.18.0 MIT, 2026-10-04; 0.8.2 MIT, 2026-12-13 | run, with miniupnpd 2.3.4 and 2.3.10 | `portmapper`: first UPnP mapping takes any free outside port |
| QR code in the terminal | [qrcode](https://crates.io/crates/qrcode) (no default features) | 0.15.0, MIT/Apache-2.0 | run, read back with OpenCV and `zbarimg` | |
| Outgoing requests | [reqwest](https://crates.io/crates/reqwest) (`rustls`, no defaults) | 0.13.5, MIT/Apache-2.0, 2026-09-08 | run | Nothing already used makes HTTPS requests |
| Comparing versions | [semver](https://crates.io/crates/semver) (`serde`) | 1.0.28, MIT/Apache-2.0, 2026-04-04 | run | Our own: the order of betas is easy to get wrong |
| Languages | [isolang](https://crates.io/crates/isolang) | 2.4.0, Apache-2.0 | run | Our own table of codes. It lacks the second codes of ISO 639-2 (`ger`, `fre`), so those are ours |
| Encoding of subtitle files | [chardetng](https://crates.io/crates/chardetng), [encoding_rs](https://crates.io/crates/encoding_rs) | 1.0.0, Apache-2.0/MIT; 0.8.44, (Apache-2.0/MIT) and BSD-3-Clause | run, with 6 encodings | FFmpeg's `sub_charenc`: has to be told which one it is |
| Backup archive | [zip](https://crates.io/crates/zip) (`deflate` only) | 9.10.0, MIT, 2026-12-18 | compiled | |

Written ourselves, because no crate fits: jobs, the daily log file, wrong-try limits, visitor address behind proxies, sessions, security headers. `tower-sessions` stores a bag of values behind a cookie; we need devices, profiles and header tokens. `tower_governor` picks its key before the body is read, so it cannot count per account.

### Toolkit and web app

| Need | Pick | Version, licence | Checked | Rejected |
|---|---|---|---|---|
| Toolkit generator | [orval](https://www.npmjs.com/package/orval), fetch client, build-time only | 8.55.0, MIT | run | `openapi-typescript`: maintenance mode, crashes on TS 7. `@hey-api/openapi-ts`: audit findings, crashes on TS 7. `kubb`: not tried, far fewer users |
| Web app | Svelte, SvelteKit, adapter-static, Vite ([0005](0005-web-framework.md)) | 5.63.0, 3.5.3, 4.0.1, 8.4.5, MIT | run | |
| Type checker | TypeScript | 6.0.3 | run | TypeScript 7: see below |
| Translations | `@inlang/paraglide-js`, `@inlang/plugin-message-format` | 3.5.1, 4.6.4, MIT | run | |
| TV focus | `@noriginmedia/norigin-spatial-navigation-core` | 4.2.1, MIT | run (desktop Chrome only) | |
| Converted films (HLS) | [hls.js](https://www.npmjs.com/package/hls.js), its `light` build and its worker as a file | 1.7.5, Apache-2.0 | run (Chromium and Firefox) | The full build: 70 KB more, gzipped, for subtitles, other sound tracks and copy protection. Safari's own HLS everywhere: only Apple's browsers have a good one |

### Docker image and Linux program

| Item | Pick | Checked |
|---|---|---|
| Build | GitHub's Intel/AMD and ARM runners, inside `rust:1-bookworm` (glibc 2.36) | not tried |
| Linux program | Runs on glibc 2.36 and newer (Debian 12, Ubuntu 24.04) | not measured |
| Image | `debian:13-slim` pinned by digest (glibc 2.41) | not tried |
| Signing | `actions/attest` 4.2.2; BuildKit provenance and SBOM | not tried |

The drafted Dockerfile, smoke test and workflow passed linters and have never run.

Rejected: musl (a second C library to test), distroless (no `apt` for stage 3 graphics drivers), building straight on a runner (ties the program to that runner's glibc), Docker's reusable build workflow (compiles the program a second time).

## Traps

### HTTPS and network

- Use `aws-lc-rs`, not `ring`: rustls deprecated its `ring` provider in 0.23.48, so `clippy -D warnings` fails. `dns-update`'s `ring` feature also pulls in OpenSSL.
- Call `rustls::crypto::aws_lc_rs::default_provider().install_default()` first in `main`.
- `axum-server` timeouts are off by default. Set `first_request_timeout` and the HTTP/1 `header_read_timeout`.
- `RustlsConfig::reload_from_pem` swaps the certificate in a running server; an open stream survived it.
- reqwest 0.13 uses the system certificate list, so the image needs `ca-certificates`. Without a list, building the client fails with an error, and doesn't panic as `Client::new()` would: build it for each request, inside the job. `SSL_CERT_FILE` names another list.
- reqwest's own limit on redirects also follows them to `http://`, and `https_only` would keep tests from using a plain stand-in. So we have a redirect policy of our own.
- reqwest's errors hold the address, also one that a redirect led to: `without_url()` before logging. `serde_json`'s errors can repeat what was sent: use your own text.
- reqwest's time limit covers the whole answer, but it has no limit on size: count while reading `chunk()`.
- reqwest uses the proxy in `HTTPS_PROXY`, also without its `system-proxy` feature. A test can see there what the real program asks for.
- `semver`'s own order counts build numbers (`1.0.0+2`), the standard doesn't: compare with `cmp_precedence`.
- `aws-lc-sys` built on x86-64 with only a C compiler, without CMake.
- Renew certificates when the authority says (ARI, `Account::renewal_info`) or at 2/3 of the lifetime, never after a fixed number of days: Let's Encrypt's default drops from 90 to 64 days on 2027-02-10, then 45 in 2028 ([notice](https://letsencrypt.org/2026/10/07/64-day-certs.html)).
- Store and reuse the ACME account. When Let's Encrypt says that it doesn't exist (`accountDoesNotExist`), forget it, or every later try fails too.
- Do not plan on DNS-PERSIST-01: [paused](https://community.letsencrypt.org/t/is-there-a-current-timeline-for-dns-persist-01-in-production/254629/2) with no date.
- `dns-update`: `set_rrset` deletes whatever else is at that name and kind, also a record that someone made since we looked. So never use it: `add_to_rrset` for what is missing, then `remove_from_rrset` for exactly what is ours. List first, `CNAME` and `AAAA` too. deSEC and Gandi keep all records of a name and kind as one, so there these two read all of them and write all back: a record that someone adds in that moment is lost. At Hetzner they share one lifetime, and ours changes that of the others. Its errors repeat addresses and whole answers. It doesn't say whether a record at Cloudflare is proxied. Of the hosts we offer, it finds the zone above a name only for Cloudflare and deSEC; the others need it exactly. Its in-memory host for tests can't list records.
- A record is written down before `dns-update` asks for it, because a crash or silence can hide that it was made. After a clear yes or no the server looks for the record, because that can be wrong: the library asks again after an `HTTP 503` and is refused if the first time had worked, and it takes a status 200 for a yes, also with `"success": false`. Not there: the line goes. After a yes it looks up to 3 times, a second apart, because a list can lag. A later look that doesn't find the record takes the line out too. After silence, a time limit, a fault of the DNS host (`HTTP 5…`) or an answer that can't be read, the next look decides: what it finds counts as ours. What is left: someone adds the very same record in the moment between our look before the change and the one after it, or before the look that comes after such a silence, or they remove ours and add the same one between two looks. Then it counts as ours, and goes with the name. Also, a list that lags longer than those looks makes a record of ours count as someone else's. After a removal it looks the same way whether the record is gone, and as long as it isn't, it stays ours and the job fails. A text record is looked for too, so a token that can only read is not saved. At Hetzner the library sets the lifetime in a second step: if only that is refused, the record is ours, with another lifetime.
- `dns-update`'s errors have up to 512 bytes of the answer, and that can repeat the token: escaped as in JSON, or cut off in the middle. Taking the token out of it doesn't work. We keep only the status and the number after `code`, and that number only from an answer in JSON: in any other text it can be a part of the token.
- `instant-acme` has no time limit on a request: put one around all of it. It doesn't use `HTTPS_PROXY`.
- Pebble has its directory at `/dir`, asks DNS over TCP, and gives an account's earlier proofs half of the time (`PEBBLE_AUTHZREUSE=0`).
- HTTP/2 has no `Host` header: the host is in the request's address. Without a fix, the check on forged requests and the one on our own address refuse everything.
- A socket that is bound but doesn't listen refuses connections at once. So the port is taken at the start, and opened with the first certificate.
- `crab_nat` must be told the router's address; on Linux read the routing table. An `fe80::` address also needs the number of the network card.
- `crab_nat` opens another outside port without an error when the one we ask for is taken: compare `external_port()`.
- `crab_nat` and `igd-next` wait too long for a home where nothing answers. `crab_nat` takes its times as an argument. `igd-next` has a fixed 10 seconds for each request after the search: put a time limit around it.
- `igd-next` takes the first device that answers its search, and any device at home can answer. Compare its address with the default gateway's, and also send the search to the gateway alone (`broadcast_address`), or a faster device hides the router.
- `igd-next` never finds miniupnpd's IPv6 service by itself. miniupnpd answers from its `fe80::` address and names its public one, and the library drops an answer that names another address. Read that address first and put it in `allowed_gateway_ips`.
- UPnP openings for IPv6 (pinholes) are only for the address that asks: miniupnpd refuses with 606 when the request comes from an `fe80::` address, or over IPv4. `igd-next` can't choose the address it sends from, so this fails on a machine that sends from temporary addresses. PCP can choose, and comes first.
- `igd-next`'s errors can hold a whole answer of the router: cut them before showing or logging.
- `igd-next` gives the same kind of error (`RequestError`) for a router that says no and for a connection that breaks off or a page that is no answer. Only `ErrorCode` is a no. With the others the port can be open.
- Each UPnP question has a connection of its own. A router that is slow to open a port can answer a later "close it" first, with "no such mapping", and then open the port.
- miniupnpd 2.3.4 (Ubuntu 24.04) refuses to end an IPv6 opening over PCP once it was renewed: "not authorized". It does take a shorter time, 2 minutes at least. 2.3.10 ends it at once.
- miniupnpd names no outside address when it has a private one: empty over UPnP, "network failure" over NAT-PMP (2.3.9 does name it there). The router in [trial 8](../trials/08-outside-access.md) does the same.
- A router's firewall that refuses with "administratively prohibited" would look like a shared address in the check with a TTL of 1, because Linux reports both as "no route to host". Known from Linux's list of errors, not tried.
- The same check calls a home's own address shared when the router names no address and passes every port on to one device (DMZ, "exposed host"): the router passes the test on too. Tried in the made-up home. Nothing tells the two apart, so what the owner reads has to name this case as well.
- A VPN on this machine can take what goes to the internet. Then 1.1.1.1 sees the VPN's address and the TTL check asks the VPN, so neither is used: whether the address is shared is "not known" unless the router names a private one.
- Asking PCP for a shorter time opens the port when the router has forgotten it. Only do it after "not authorized" over IPv6. miniupnpd answers "no resources" when it is asked over IPv4 to close what it doesn't have.
- NAT-PMP and UPnP don't tell when this machine got another address: over NAT-PMP the router then says "closed" for the new address and keeps the opening to the old one. Compare the address first.
- UPnP closes a port by its number alone, and a router without its "secure mode" closes the one of another device too. Look whose it is first (`get_generic_port_mapping_entry`, one by one): the address, and the port on this machine, because another program here can have it. Some routers don't tell. Then we ask for our own opening again, for 2 minutes: error 718 means that another device has the port, and a yes that it is ours, so we close it. After any other answer it is left to end by itself. When a router's list ends (error 713) without the port, nobody has it. What is left: a router that gives the port away without looking whose it is says yes, and then we close the other device's.
- Some routers only know UPnP openings without an end (error 725). A crash would leave the port open for good, so for us that is a refusal.
- A router can say yes to an hour and open the port for longer, or for less. PCP and NAT-PMP name the time in the answer. Over UPnP only the router's list has it (`lease_duration`, 0 for no end), so look there after each yes. Longer than an hour, or less than 10 minutes, which is twice the time between two looks: close it at once, and count it as a refusal. In between, its own time counts. If the router doesn't close it, the file has the router's own end. What is left: a UPnP list that doesn't tell, UPnP pinholes, which have no list, a crash or a lost answer before we could see the time, and a list that says 0 although the opening ends, which costs that router's owner this way to open the port. Tried with miniupnpd and changed questions and answers. Which real routers do any of this is not known.
- PCP, NAT-PMP and UPnP can each be asked for the same port on the same line, and a router can keep that as one opening. Then closing one closes the others, so leave alone what is beside the one in use.
- An answer can get lost after the router opened the port. PCP and UPnP pinholes find it again by the same question; miniupnpd then gives the same number.

### Logs and settings

- `tower-http`'s trace layer logs the full address by default. Leave the `trace` feature off and log the route pattern.
- The log level setting applies to Rustfin only; other crates stay at `warn`. With everything at `trace`, the CSRF layer logged a full video pass address. Ignore `RUST_LOG`.
- A `clippy.toml` ban on `expose_secret` works. The same for `Request::uri` is written but never triggered in a probe.
- A secret typed into the wrong setting is repeated in the parse error: print settings errors to the console only.
- `deny_unknown_fields` catches misspelled settings.

### Database

- Open with write-ahead logging, `foreign_keys`, `busy_timeout` 5 s. Start every write with `begin_with("BEGIN IMMEDIATE")`. For `synchronous`, see [0009](0009-security-defaults.md).
- `VACUUM INTO` gave 5 consistent copies while 4 writers ran, and worked from a second process beside a running server (run). It refuses to overwrite, and an interrupted run can leave a broken file: write a temporary name, then rename. Create it owner-only.
- A database from a newer version fails with `MigrateError::VersionMissing`: say so in plain words. `build.rs` needs `cargo:rerun-if-changed=migrations`.
- Checked queries (`query!`) need a committed `.sqlx` folder and `cargo sqlx prepare --check` (not tried).

### API description and toolkit

- `utoipa` 6.0.0 ignores serde's `rename_all_fields` ([#1533](https://github.com/juhaku/utoipa/issues/1533)): the description said `job_id`, the server sent `jobId`. Put `rename_all` on each enum variant.
- Every route that takes JSON must list 400, 415 and 422, or Schemathesis fails. Use our own JSON extractor: axum's error message repeats what was sent.
- Schemathesis 4.36.4 compares a whole event (`data` and `event`) with the schema, while we describe the JSON inside `data`, which is what orval's reader uses. So `/v1/live` is left out of its run, and a test in the server checks each live event against its schema.
- Proving the toolkit matches: `git add -N . && git diff --exit-code` after generating. Plain `git diff` misses new untracked files.
- orval settings: `client: "fetch"`, `mode: "split"`, `clean: true`, `urlEncodeParameters: true` (off by default, so `a/b` in an ID changes the path), `title: () => "Operations"`, `fetch.runtimeImplementationStyle: "shared"`, `fetch.httpClientInjection: "factory"`.
- Pin orval exactly: it releases about weekly and output can change. `clean` wipes its folder, so hand-written files live outside it.
- orval copies its own `runtime.ts` into the output and states no exemption: `toolkit/LICENSE` also holds orval's MIT notice.
- orval's own reconnecting stops for good, without an error, when a proxy answers with its own page. The toolkit reconnects itself and uses orval only to read the events.
- Read live updates with `fetch`, not `EventSource`, which cannot send a header. One stream per tab, closed while hidden: plain HTTP/1.1 allows 6 connections per site. Keep-alive every 15 s, `X-Accel-Buffering: no`, and leave the stream out of request timeouts.
- `oasdiff` (1.46.0, Apache-2.0) is for breaking-change checks once `/v1` is frozen.

### Web app

- TypeScript 7.1.2 crashes SvelteKit 3.5.3 when Bun runs Vite (Bun 1.4.4 and 1.5.0, [#39747](https://github.com/oven-sh/bun/issues/39747)). Pin 6.0.3 and hold the major bump.
- SvelteKit 3 settings live in `vite.config.ts`; `svelte.config.js` stops the build. `$lib` is now `#lib`.
- Paraglide's documented setup loads its plugin from a CDN at build time: point `modules` at the installed package.
- Run `vite build` before `svelte-check` on a fresh checkout.
- Set `version.name` to the commit; the default is a timestamp.
- `rust-embed`: `#[allow_missing = true]` lets `cargo test` run without a web build; a release build must then refuse an empty web folder.
- Page security policy traps: [0009](0009-security-defaults.md).
- First load in the skeleton was 44 KB gzipped, with one screen.

### Docker

- The program must handle `SIGTERM` itself: it is process 1.
- The slim image has no `curl`: health check is `rustfin health`.
- A folder Docker creates for a bind mount belongs to root: name the folder and the `chown` to run.
- `ubuntu-latest` moved to Ubuntu 26.04, so a program built there needs a newer glibc than Debian 12 has.
- A new GHCR package starts private, and making it public [cannot be undone](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility).
- Build arguments appear in the provenance record: never pass a secret as one.
- `runs-on: ${{ matrix.runner }}` reads as a runner variable under [REVIEW.md](../../REVIEW.md). Write the two jobs out, or explain it in the pull request.
- Dependabot needs `bun` and `docker` added.

## Why

- Library first ([AGENTS.md](../../AGENTS.md)): own code only where the table says why.
- One program with the web app inside: the image and the Linux program are the same bytes.
- Server-Sent Events: one-way is enough, with the same sign-in as every route.

## Consequences

- `zxcvbn` must pass `cargo deny` when added. The `zip` crate has not been run with these settings.
- reqwest with rustls made the release program 5.3 MB larger: 24.3 MB instead of 19.1 MB (2026-12-22, x86-64).
- HTTPS at home (`dns-update`, `instant-acme`, TLS in `axum-server`) made it 19.5 MB larger: 44.2 MB instead of 24.6 MB (2026-12-23, x86-64). About 8 MB of the program's code was `dns-update`, which brings every DNS host it knows (`cargo bloat`, an estimate).
- So a release build has `lto = "fat"` and `codegen-units = 1`: 28.0 MB instead of 44.2 MB for the same code. `lto = "thin"` saved nothing. The build takes longer: 264 seconds instead of 166 on one machine, side by side. On GitHub's runners it is not measured yet.
- The ARM build is not measured (`aws-lc-sys` compiles C). Try it in the first piece.
- Live updates arrive at once through Caddy 2.11.9, nginx 1.24.0 and Traefik 3.8.3, and stayed open for the 200 seconds of the test, over HTTP/1.1 and HTTP/2 (2026-12-23, see the [guide](../guides/reverse-proxy.md#how-this-was-checked)). They are not tried on a real iPhone.
- `dns-update` is young. Fallback: our own Cloudflare-only client.
- `dns-update` reads an answer of any length, for up to 10 seconds. A DNS host that sends one without an end can fill the memory. Only the DNS host itself could do that, over a checked HTTPS connection, so we accept it.
- FFmpeg is not in the image until stage 2 ([0003](0003-ffmpeg.md)).
