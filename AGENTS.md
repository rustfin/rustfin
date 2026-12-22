# AGENTS.md

Instructions for AI coding agents working in this repo. What Rustfin is and where it is going: [README.md](README.md) and the [plan diagrams](docs/plan/rustfin-plan-diagrams.html). How changes are reviewed: [REVIEW.md](REVIEW.md).

## Hard rules

1. **Clean-room.** Never read Jellyfin's source code, ever. That means no Jellyfin repo or fork on GitHub (jellyfin, jellyfin-web, any jellyfin-plugin-*), no program files inside a Jellyfin Docker image (DLLs, the web client's JavaScript bundles), no code in search snippets, and never pasting it into anything. Allowed: Jellyfin's public user docs (jellyfin.org/docs), its public API reference docs, using a running Jellyfin the way a user would (web UI, HTTP API), and reading Jellyfin backup and data files (data, not code). If a page or search result shows Jellyfin source code, close it and do not use it.
2. **Public repo hygiene.** This repo is public. Nothing private goes into a file, commit message, pull request, issue or web request: no server names, hostnames, IP addresses, local usernames, home-folder paths, people's names, or real media or Jellyfin data. Don't name the maintainer in repo text; write "the maintainer".
3. **GitHub-hosted CI only.** Every job uses `runs-on: ubuntu-latest` (or another GitHub-hosted image). Never a self-hosted runner, never a runner variable.
4. **Generated test data only.** Test videos are tiny FFmpeg test patterns (`testsrc2`, `smptebars`, `sine` audio), never real movies. Test data is generated or made up.
5. **Library first.** Use an established open-source library before writing your own. Its license must fit the part it goes into (see "Licensing map").

## Commands

```bash
cargo build
cargo test
cargo run               # start the server (settings: README.md, "Run it")
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo deny check        # licenses, bans, sources, advisories (cargo install --locked cargo-deny)
cargo audit             # RustSec advisories against Cargo.lock (cargo install --locked cargo-audit)
```

CI (`.github/workflows/ci.yml`) runs all of these except `cargo run` and `cargo build` (clippy and test already compile everything) on every pull request, on every push to `main`, and weekly. Its jobs are `check`, `audit` and `deny`.

`.github/workflows/build.yml` builds the Linux program and the Docker image on Intel/AMD and ARM and runs `docker/smoke.sh` on both, on every pull request and push to `main`. From `main` it also publishes the signed `edge` image, kept private until the beta. To build the image yourself, on Intel/AMD:

```bash
cargo build --release
install -D target/release/rustfin docker/dist/rustfin-amd64   # rustfin-arm64 on ARM
docker build -t rustfin docker
```

## Layout

- `crates/` — the Rust workspace members. `crates/rustfin-server` builds the `rustfin` binary:

  | In `crates/rustfin-server/` | What it does |
  |---|---|
  | `src/main.rs` | Commands, and the order of start and stop |
  | `src/settings.rs` | Settings file, `RUSTFIN_` variables, folders. A new setting also goes in `KEYS` |
  | `src/db.rs` | Opens the database, runs migrations, daily upkeep |
  | `src/http.rs` | Routes, limits, request log, shutdown, `rustfin health` |
  | `src/jobs.rs` | Scheduled jobs, saved in the `jobs` table |
  | `src/logging.rs` | The log, and what keeps secrets out of it |
  | `migrations/` | Built into the program. Never edit one that was released: add a new one |
  | `tests/` | Start the real program on a temporary folder |

- `docker/` — the image, and the test that runs it the way owners would.
- `docs/` — project docs. `docs/plan/` holds the plan diagrams.
- `docs/decisions/` — one numbered record per decision, listed in its README.
- `docs/flows/`: TLA+ models and charts of the account, restore, link, profile and video pass rules. The spec wins where a model differs.
- `docs/trials/` — write-ups of stage 0 trials: what was tried, the result, the fallback.
- `trials/` — throwaway prototypes. Outside the Cargo workspace (`exclude` in `Cargo.toml`), so CI never builds them. Never promote trial code into `crates/`; rewrite it.

## Secrets and logs

- Hold a password, token or key in `logging::Secret`. It prints as `[REDACTED]`, and `clippy.toml` bans `expose_secret` except where an `#[expect]` says why.
- Never log an address, query or header: log the route's pattern. Tokens start with `rf_<letter>_`, so the log writer can shorten one that slips through. Add every new path to the log to the test in `logging.rs`.

## Process

- Every pull request links its spec issue with a `Spec: #<n>` line (template: `.github/pull_request_template.md`). Changes nobody sees (docs, CI, tests, dependency bumps) may say `No spec: maintenance — <reason>` instead. Dependabot PRs are exempt.
- Conventional Commits. Squash merge only, so `main` has a straight history.
- `main` is the only long-lived branch until the first release. Work on short-lived `feat/`, `fix/` or `chore/` branches.
- Every source file starts with a one-line comment saying what it is for. Comments explain why, not what.

## Licensing map

- Server and web app, including the Chromecast receiver: AGPL-3.0-only (root `LICENSE`, `license` in `Cargo.toml`).
- MIT, each with its own `LICENSE` file in its folder when added: the toolkit, the app connection description, the starter app template, the sample plugin and the sample theme.
- Docs: text is CC BY 4.0; code and command examples in the docs are MIT ([decision 0004](docs/decisions/0004-docs-license.md)).

New code goes in the part it belongs to and takes that part's license.

Which dependency licenses each part may use (the maintainer's rule, 2026-12-17):
- **Server, web app and Chromecast receiver (AGPL-3.0-only):** any license that can be combined into an AGPL-3.0 program. That is the permissive licenses, MPL-2.0, LGPL-2.1-or-later, LGPL-3.0, GPL-2.0-or-later, GPL-3.0 and AGPL-3.0, plus OFL-1.1 for fonts. Never GPL-2.0-only, and never a non-commercial or no-changes license. Rust crates are checked by `cargo deny check` (the allow list in `deny.toml`); JavaScript packages follow the same list and are checked in review.
- **MIT parts (toolkit, app connection description, starter template, sample plugin and theme):** permissive licenses only (MIT, Apache-2.0, BSD, ISC, Zlib, 0BSD, CC0, Unicode), so anyone can copy them into an app under any license.
- **Trial prototypes in `trials/`:** the same rule as the part they try out.

## Deploy

Nothing deploys yet. There is no release and no hosted service. The private `edge` image follows `main`.

### Rollback

Undo a change by reverting its squash commit on `main` in a new pull request.
