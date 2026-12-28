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
cargo build             # --release needs the web app built first, see below
scripts/ffmpeg.sh       # once, the FFmpeg that the tests use, into target/ffmpeg/
cargo test
cargo run               # start the server (settings: README.md, "Run it")
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo deny check        # licenses, bans, sources, advisories (cargo install --locked cargo-deny)
cargo audit             # RustSec advisories against Cargo.lock (cargo install --locked cargo-audit)
cargo run -- openapi > api/openapi.json   # write the description again after a change to /v1 (a test compares them)
scripts/check-https.sh  # HTTPS at home with a test certificate authority, in a network namespace of its own (needs sudo)
scripts/check-api.sh    # look for answers the description doesn't mention, on a server of its own (needs uv)
scripts/made-up-home.sh # outside access in made-up homes with a real router program (needs Linux, sudo and miniupnpd). With names of cases, only those
```

The toolkit and the web app need [Bun](https://bun.sh), in the version `package.json` names. Run `bun install` once, then in `toolkit/`:

```bash
bun run generate        # write src/generated/ again after a change to api/openapi.json
bun run check           # types
bun test                # against the real server: run `cargo build` first
```

In `web/`:

```bash
bun run build           # a debug build of the server shows the new files at once, a release build has them inside
bun run check           # builds, then checks types
bun run test            # the rules for screens, on the source
bun run e2e             # three browsers against the real server: run `cargo build`, `bun run build` and `scripts/ffmpeg.sh` first
bun run dev             # shows changes while you type; start the server too (`cargo run`, on port 8420)
bunx --bun playwright install --with-deps   # once, the browsers for e2e
```

CI (`.github/workflows/ci.yml`) runs on every pull request, on every push to `main`, and weekly. Its jobs are `check` (format, clippy, `cargo test`, `scripts/check-https.sh`, `scripts/made-up-home.sh`), `toolkit` (`bun audit`, everything for the toolkit above, `scripts/check-api.sh`; it also fails when `src/generated/` doesn't match the description), `browser` (everything for the web app above, for each browser on a machine of its own, and on two for WebKit), `web` (passes when all of those did), `audit` and `deny`.

`.github/workflows/build.yml` builds the web app, then the Linux program with it inside and the Docker image on Intel/AMD and ARM and runs `docker/smoke.sh` on both, on every pull request and push to `main`. From `main` it also publishes the signed `edge` image, kept private until the beta. To build the image yourself, on Intel/AMD:

```bash
(cd web && bun run build)
cargo build --release
install -D target/release/rustfin docker/dist/rustfin-amd64   # rustfin-arm64 on ARM
scripts/ffmpeg.sh docker/dist/ffmpeg-amd64                    # ffmpeg-arm64 on ARM
docker build -t rustfin docker
```

## Layout

- `crates/` — the Rust workspace members. `crates/rustfin-server` builds the `rustfin` binary:

  | In `crates/rustfin-server/` | What it does |
  |---|---|
  | `src/main.rs` | Commands, and the order of start and stop |
  | `src/settings.rs` | Settings file, `RUSTFIN_` variables, folders |
  | `src/edit_settings.rs` | Settings through `/v1`: showing them, changing the file, restarting. Also the ones that go in a backup |
  | `src/db.rs` | Opens the database, runs migrations, daily upkeep |
  | `src/http.rs` | Listening, limits, security headers, allowed websites, request log, shutdown, `rustfin health` |
  | `src/https.rs` | HTTPS at home: its certificate, the two jobs that look after it and the name, its routes, `rustfin https` |
  | `src/dns.rs` | The DNS records of the server's name: which are ours, and changing only those |
  | `src/outside.rs` | Outside access: the server's names, the job that keeps the port open or closes it, its file `outside-access.json`, what the name leads to, its route, `rustfin outside-access` |
  | `src/outside_check.rs` | The one-time link that shows whether the server is reached from outside, its routes, `rustfin outside-access check` |
  | `src/api.rs` | `/v1`: its routes, the one error form, JSON input, the description |
  | `src/accounts.rs` | Accounts of people and households, and every change to who may do what |
  | `src/households.rs` | Adding a household, the picker, opening and leaving a profile, PINs |
  | `src/sign_in.rs` | Signing in and out, one's own password |
  | `src/sessions.rs` | Tokens and the cookie, who signed a device in and who is watching, the guards for routes, signed-in devices |
  | `src/links.rs` | Invites and reset links, joining, and setting a new password with a link |
  | `src/api_keys.rs` | API keys |
  | `src/libraries.rs` | Libraries and their folders, and choosing a folder on the server |
  | `src/titles.rs` | Who may see a title, their list, page and pictures, and opening their files |
  | `src/series.rs` | The seasons and episodes of a series, and which episode comes next for someone |
  | `src/scan.rs` | Looking through the libraries for films, episodes and the subtitles beside them: what is new, changed, moved and gone |
  | `src/group_series.rs` | Which files are one episode, and which episodes one series: `group` for libraries of series |
  | `src/names.rs` | What the names of a file and its folder say about a film, which film a subtitle file belongs to, and what its name says |
  | `src/episodes.rs` | What the names of an episode's file and folders say, and which episode a subtitle file belongs to |
  | `src/probe.rs` | Asking ffprobe what is in a video file, and `files.tracks`, which holds it |
  | `src/languages.rs` | One way to write each language, whatever a film or the name of a file calls it |
  | `src/pictures.rs` | Keeping the pictures of titles, taking one from the file of a film or an episode that has none, and removing those of titles that are gone |
  | `src/tmdb.rs` | The key for TMDb and its routes, and the job that finds films and series there: what surely is that one, its information and pictures. One question for each season, and none for an episode |
  | `src/ratings.rs` | The age that each country's ratings are for. Series have a table of their own |
  | `src/decide.rs` | How a file is played, and why |
  | `src/keyframes.rs` | Where the picture of an MP4 or MKV can be cut as it is, from its index, and when its sound ends |
  | `src/convert.rs` | How a film is cut in parts, what FFmpeg gets for that, and the life of each conversion |
  | `src/ffmpeg.rs` | Finding a good FFmpeg at the start, and the one way to start it or ffprobe with a film |
  | `src/playback.rs` | Playback sessions, video passes, sending a file, who is watching what |
  | `src/progress.rs` | Where someone is in a film or an episode: which places count, what they can carry on with, marking as watched |
  | `src/subtitles.rs` | Which subtitles a film has, reading them with FFmpeg, and sending them as WebVTT |
  | `src/pick.rs` | Which sound and subtitles a film starts with when nobody asked for one |
  | `src/abilities.rs` | What a signed-in device can play, as it says itself |
  | `src/account_settings.rs` | Small values people keep for themselves, such as a subtitle size |
  | `src/passwords.rs` | Hashing passwords and PINs, Jellyfin's old format, which rule each one meets |
  | `src/tries.rs` | How long to wait after wrong passwords, PINs, setup codes and links |
  | `src/activity.rs` | Who did what, when and from where, and its route |
  | `src/setup.rs` | Claiming a new server: the setup code, who may use it, the first admin, `rustfin setup-code` |
  | `src/recover.rs` | `rustfin recover-admin` |
  | `src/record.rs` | The access record's file and its copy beside the backups |
  | `src/self_check.rs` | All warnings for admins, their route, and saying them in the log |
  | `src/updates.rs` | The daily look for updates on GitHub, and its route |
  | `src/backup.rs` | What goes in a backup, making, listing and removing one, and checking one that anyone may have made |
  | `src/restore.rs` | Preparing a restore, the question before it, applying the access record, and the swap at the next start |
  | `src/review.rs` | The accounts an admin has to look at after a restore |
  | `src/clock.rs` | The time, which tests can move |
  | `src/testing.rs` | For tests of routes: a server with a real database, a first admin (or none yet) and a clock to move |
  | `src/visitor.rs` | Who is asking: address, HTTPS, and home, outside or not sure |
  | `src/router.rs` | This machine's place in its network, whether the home shares its IPv4 address, and each way to ask the router to open, renew and close a port |
  | `src/live.rs` | `/v1/live`, the live updates |
  | `src/web.rs` | The web app's files, with their own headers: every address outside `/v1`, `/s` and `/health` |
  | `src/jobs.rs` | Scheduled jobs, saved in the `jobs` table, and their routes |
  | `src/logging.rs` | The log on the console and in files, and what keeps secrets out of it |
  | `src/logs.rs` | Reading the log files, for admins |
  | `migrations/` | Built into the program. Never edit one that was released: add a new one |
  | `tests/` | Start the real program on a temporary folder |

- `api/`: the description of `/v1`, printed by `rustfin openapi`. MIT. Never edit it by hand.
- `toolkit/`: the TypeScript package for building apps. MIT, no runtime dependencies, not on npm yet. Never edit `src/generated/`: orval writes it from `api/openapi.json`. By hand: `src/index.ts` (the client), `src/live.ts` (live updates) and `example.ts`, which `README.md` repeats.
- `web/`: the web app, AGPL. SvelteKit, built to plain files. With `toolkit/` it is the Bun workspace.

  | In `web/` | What it does |
  |---|---|
  | `vite.config.ts` | All settings of the build, the page policy included |
  | `messages/en.json` | All text |
  | `src/lib/theme.css` | All colors, fonts and sizes, as `--rf-*` settings. `theme.ts` changes them in the running app |
  | `src/lib/base.css` | How plain buttons, fields and links look |
  | `src/lib/screens.ts`, `src/lib/screens/` | The screens by name. `replaceScreen()` puts another one in its place |
  | `src/app.d.ts` | What the app keeps with a place in the browser's history |
  | `src/lib/spots.ts`, `Spot.svelte` | Spots for plugin panels, which are custom elements |
  | `src/lib/layout.ts`, `tv.ts` | Choosing the TV layout, and its arrow keys |
  | `src/lib/session.svelte.ts` | Every call to the server (`ask`), who is signed in, live updates, and which page someone may see |
  | `src/lib/problem.ts` | The words for each refusal, by its code |
  | `src/lib/Form.svelte`, `Field.svelte`, `Choice.svelte`, `Dialog.svelte`, `Reveal.svelte`, `Row.svelte`, `Menu.svelte`, `Moving.svelte` | What screens are made of |
  | `src/lib/link-secret.ts`, `OpenedLink.svelte` | The secret of a link, and what the page of an invite or a reset link says when it doesn't work |
  | `src/lib/PasswordAgain.svelte` | The dialog that asks for the password again |
  | `src/lib/account/` | The parts of the account page |
  | `src/lib/Tabs.svelte` | Names in a line, one of them open. Each is an address |
  | `src/lib/TopBar.svelte`, `Notice.svelte` | The bar and menu of every signed-in page, and a line about what goes on that moves nothing |
  | `src/lib/films/` | The films of the wall and of the row above it, kept while the app is open (`wall.svelte.ts`, `started.svelte.ts`), one tile, their words. The top that the pages of films and series share (`Page.svelte`), a season and its episodes (`Season.svelte`, `Episode.svelte`, `Description.svelte`), and marking as watched (`watched.ts`). For a film that plays: what comes between two episodes (`Next.svelte`), giving it to the browser's player (`player.ts`), saving where someone is (`place.ts`), its subtitles (`subtitles.ts`, `vtt.ts`), and the list of sounds and subtitles (`Tracks.svelte`, `tracks.ts`) |
  | `src/lib/libraries/` | The parts of the libraries page, and TMDb's logo and notice |
  | `src/lib/setup/` | What the set-up page and the page that restores a backup share, and the parts of that one. `Page.svelte` goes around both, and says when setup is closed, refused or held by a restore |
  | `src/routes/` | One folder per address. It names a screen, and says who may see it |
  | `src/rules.test.ts` | Fails on a color or font outside the theme, untranslated text, and calls around the toolkit |
  | `e2e/` | The app in Chromium, Firefox and WebKit, against the real server. `server.ts` starts one: `server` is shared and set up, a test that changes something takes `testAlone`, which starts its own. `Server.proxy()` shows it at an address at home, on plain `http://` |

- `scripts/`: checks that both CI and people run. `stand-ins.py` takes the place of Cloudflare, public DNS and Let's Encrypt in `check-https.sh` and `made-up-home.sh`. `odd-router.py` makes the router in `made-up-home.sh` slow or unclear.
- `docs/guides/`: how owners set something up. Only steps that were tried. One that still has to be tried says so until it is.
- `docker/` — the image, and the test that runs it the way owners would.
- `docs/` — project docs. `docs/plan/` holds the plan diagrams.
- `docs/decisions/` — one numbered record per decision, listed in its README.
- `docs/flows/`: TLA+ models and charts of the account, restore, link, profile and video pass rules. The spec wins where a model differs.
- `docs/trials/` — write-ups of stage 0 trials: what was tried, the result, the fallback.
- `trials/` — throwaway prototypes. Outside the Cargo workspace (`exclude` in `Cargo.toml`), so CI never builds them. Never promote trial code into `crates/`; rewrite it.

## Adding a `/v1` route

1. Write the handler with `#[utoipa::path]` above it and an `operation_id`, and name it in `routes()` in `api.rs`. That adds it to the server and to the description.
2. Guard it: the first argument of the handler is one of the guards below. Add the matching errors, `GuardErrors`. The test `every_route_is_guarded` in `sessions.rs` fails for a route that anyone but an admin with a fresh password can call, unless you add it to one of its lists.

   | First argument | Who gets in |
   |---|---|
   | `ConfirmedAdmin` | An admin who typed their own password on this device in the last 15 minutes. For accounts, rights, links, API keys, backups and security settings |
   | `Admin` | Any admin |
   | `Confirmed` | Everyone who is signed in and typed their own password on this device in the last 15 minutes |
   | `SignedIn` | Everyone who is signed in. Check yourself that they only reach what is theirs |
   | `OrKey<Admin>`, `OrKey<SignedIn>` | The same, and their API keys. Of the others only `Viewer`, `ByItself` and `Anyone` let a key in. Never for accounts, rights, links, API keys, backups or server settings |
   | `Viewer` | The person who is watching right now, and their API keys. Only for a `GET` that a page asks for by itself, as with a picture: it can't send the switch number then |
   | `ByItself` | As `OrKey<SignedIn>`, for what a player sends by itself, as where someone is in a film. It never counts as use, so it keeps no profile open |
   | `OnHousehold` | A device that a household signed in, whoever is watching, and also when nobody is. For the picker |
   | `Anyone` | Every sign-in and API key, also with nobody picked or from a screen that is out of date. Only for `getMe` and `signOut` |
   | none, and `security(())` | Anyone |

   All but `Viewer`, `Anyone` and none refuse a request from a screen that shows someone else. All but `OnHousehold`, `Anyone` and none refuse a household where nobody is picked. See "Who is asking".

3. List every answer it can give. `CommonErrors` goes on every route. Take JSON with `Input<T>`, never axum's `Json`, whose errors repeat what was sent, and add `InputErrors`. Take the ID in an address with `Id`, and what comes after `?` with axum's `Query`, with `QueryErrors`.
4. Fail with `Failure`, which becomes an `ApiError`, the only error form. Its message is fixed text a person can act on.
5. Ask where a call comes from with `Visitor`. Never read a forwarding header yourself. Treat `NotSure` as not home, except in setup for the 15 minutes after `rustfin setup-code`.
6. An enum whose variants have fields needs `rename_all` on each variant: `utoipa` ignores `rename_all_fields`.
7. A new method or request header also goes in the list for other websites in `http.rs`.
8. Write the description again, then the toolkit (see "Commands").

## Who is asking

Two people are behind a request: the account that signed the device in, and the person who is watching. `Session` in `sessions.rs` holds both, and nothing else decides it.

- **Who is asking is the person who is watching.** `SignedIn::account` is always a person, never a household, so a route needs no thought about households. Someone who signs in themselves, and an API key, is always that one person.
- A household is an account without a role (`Account::role` is none). It has no rights and never watches. With nobody picked it is nobody.
- `sessions.watching_id` says who is watching on a household's device. Setting it, also to the same person, raises `switch_number` and clears the password that was typed: a trigger does it. Set it only through `Session::switch`, which also gives the device a new token, or to nobody.
- A screen sends the number it was loaded with in `Rustfin-Switch-Number`. `Session::again`, and so `Change::start`, refuses when it changed since the request came in.
- Whether a device is locked on a kids' profile, and what a profile asks for, is worked out from the tables each time, and again in the write that opens it (`may_switch` in `households.rs`). Never save it.
- After 4 hours without use a grown-up's profile counts as closed, and the next request, whatever it is, saves that. A request with `Rustfin-Background` is no use. Live updates never are.

## Changing access

Access is a role, a rating cap, libraries, a password, a PIN, a household, a reason an account is off, or an API key.

- A route changes it through `accounts::Change`: `start`, the queries, `save`. That is one write. Only `POST /v1/setup`, `/v1/join` and `/v1/reset-password` don't, because nobody is signed in there: each does the same in one write of its own, and then calls `app.record.saved`. `save` does that by itself: nobody hears "done" before the access record is on disk. `start` looks again at who is asking, and `save` writes the activity line. It refuses to lose the last working admin, and to leave someone without a password and a rating cap in a household with a kids' profile.
- Never write the `access_record` table (only a restore does): triggers in the migration keep it equal to the tables, in the same write. A new kind of access needs a column in the view `access_now` and in the table, triggers on the table it lives in, and a line in the test `the_access_record_follows_every_change`. When it names something that can be removed, as a library, that also has to go from the lines of people who aren't in the database: see `library_forgotten` in migration 0008. A restore has to apply it too: see "Backup and restore".
- A new password goes through `accounts::set_password` only. It signs out the other devices, closes that person's profile on households' other devices, and changes the stamp, which also ends the wait after wrong passwords.
- A PIN only opens a profile on a household's device. It never signs anyone in, and never counts for `Confirmed`. The count of wrong ones is in the database, because a restart must not clear it. `sign_in::check` clears it after a right password.
- An account is off while it has a row in `account_off`. Add or clear only your own reason. Adding one signs the account out. For a household that is every device it signed in. A person's profile only closes, and the household's device stays signed in.
- A higher rating cap, taking the cap away, the role of admin and another household close that person's profile: triggers do it in the same write. More libraries don't. A new kind of right needs one too, and a line in the test `a_profile_closes_when_its_person_changes`.
- Triggers in the migration end links: a new password, a newer reset link, and whatever takes away an admin's role or switches them off. A route doesn't have to do it. A new way to lose an account or a role needs a trigger there and a line in the test `changes_end_the_links_they_have_to`.
- Only `links.rs` marks an invite or a reset link as used, in the same write as what it was for. Never on opening it: previews open links too. The link of the outside check is another kind: its page uses it up (`outside_check.rs`), and only for a visit from outside.
- The first admin ends setup: a trigger does it in the same write, also for `recover-admin`. Nothing may open setup again.
- Don't keep access in memory. A command can change the database while the server runs, and the next request has to know.
- Take the time from `App::clock`, so tests can move it.

## Playing a video

A film goes out through a **playback session**: one sign-in or API key, one person, one title. Its **pass** is a token in the address, `/s/<pass>/video`, because a TV has no sign-in and a Chromecast asks from its own website.

- `Playback::look` in `playback.rs` is the one place that says whether a pass works, and if not, why. It works that out from the tables each time: the person is on, the sign-in is there, the switch number is the same, they reach the library and the rating fits, no 24 hours since the pass was made, no 2 hours of silence. A new way to lose access goes there, with a line in the test `every_ending_cuts_off_a_long_answer_and_keeps_its_reason`.
- `playbacks.ended` only keeps a final reason: a stop, one that a request or the conversion ran into, and, by a trigger, that an account was off which is switched on again. Silence and the time limit are never saved: after those `renewPass` gives the same session a new pass, which takes the place of the old one. Neither is `film_gone`, when the person may see the film and all its files are gone right now: once they are back, the pass works again, or can be renewed if it is too old by then.
- `on_chromecast` skips the switch number and nothing else, and doesn't keep the profile open on the device it came from.
- **To send a file**, open it with `titles::open_path`, answer with `ServeFile` for what is open (`open_as_path`), and put the body through `while_it_works`. That looks again every 5 seconds, right before a piece goes out, and counts as use. What the web server and the system have already taken over can still arrive.
- **Where someone is in a film** is saved for the person and the title, never for the file. `Place` in `progress.rs` says what a place means, and `save_place` in `playback.rs` which ones count: only one that is another than the last that this playback session reported (`playbacks.position_ms`, at first where it began), and none after the session is over for good. Otherwise a film that was left paused would take the place of what was watched elsewhere since.
- `playbacks.sound` is the stream that is heard: the one that was asked for, or what `pick::sound` picks. `with_sound` in `playback.rs` says which, and how the film is played with it. The file is chosen first (`titles::choose`), whatever sound someone wants, because an app names a sound by its number in that file.
- An app changes the sound with a second playback session and then stops the first. And whoever goes on to another film, or loads the page again, starts the new one before the server has let go of the old one. So a start on a device that has a converted film open may go above the limit of conversions, up to twice as many (`leaves_another` in `playback.rs`).
- **A language** goes out and into the database only as `languages::read` writes it. It takes what is in a film, the name of a file and what an app saved.
- **Subtitles** go out as FFmpeg reads them, from 30 seconds before the place to the end: nobody waits for a whole film, and nothing is kept. One FFmpeg for each request, and one for each pass: a newer request ends the older one. It also ends when the answer is closed, when the pass ends, and when it has run for an hour more than the film is long. Where a film has no line for minutes, FFmpeg waits as long as the film takes, so the next one comes only about 5 minutes before it is needed. Until then `with_signs_of_life` sends an empty one every 5 seconds, and `end_of` looks as often whether the pass still works, because `while_it_works` only looks when a line goes out. Neither is a use of the pass, or a paused film would never fall silent.
- FFmpeg writes them as ASS, and `words` in `subtitles.rs` makes WebVTT of that. FFmpeg's own WebVTT has the drawings of ASS in it as text. Whatever is in the file, only words, line breaks and `<b>`, `<i>` and `<u>` go out.
- **The times of the lines have to be those of the player.** For `as_is` that is what the file says (`-copyts`), as Chromium and WebKit do it. Firefox begins every file at 0, so there the lines are late in the rare MP4 in which nothing begins at 0. A converted film always begins at 0, and then FFmpeg counts the same way by itself, but from the place it jumped to. A file beside the film counts from where the film begins, which is what ffprobe calls `start_time`: for `as_is` the server adds that. The test `the_lines_come_with_their_picture_however_the_film_begins_and_is_played` compares each with a flash in the picture: add a clip there for a new kind of film.
- An answer that ends without an error is whole, or has all that fits in 20 MiB (`MOST_SENT`). Everything else cuts it off, so that the app asks again. A file beside a film without a single line is a 404.
- Everything under `/s` answers any website, without cookies, and never says why an address doesn't work. It is outside `/v1`, so the description of `startPlayback` explains it to people who write apps.
- `playbacks` keeps the file, the way and the reasons it started with, and a new pass goes on with them. A pass opens only the kind of address its way has: `/video` for `as_is`, `/index.m3u8` and its parts for the others.
- Tests that aren't about finding films add them with `TestServer::add_title` and `add_film`.
- **Every part has to begin exactly where the playlist says, whichever start of FFmpeg made it.** So a converted film gets a steady rate of pictures, and all starts count the same pictures and the same pieces of sound. A new option for FFmpeg can break that without an error: the tests in `convert.rs` read a clock in the picture and beeps in the sound, after jumps too. Add a clip there for a new kind of film.
- FFmpeg traps that those tests know: `-force_key_frames` counts from where that FFmpeg started, not from the start of the film. The segment muxer names a part before it is written, without `-fflags +flush_packets`. It moves all times when something begins below 0, unless both it and the parts are told not to. `-ss` alone drops a picture that began before the place and is still shown there. FFmpeg learns that the sound has ended only when the whole film has, so silence after it needs `keyframes::sound_length`, and browsers stop where the sound does. The segment muxer counts the places to cut from the first picture it gets, which in many files comes a moment after the start: `Picture::AsIs`.
- FFmpeg says that a part is ready with the end of its last picture. Of a copied one that can be long before the next part, and a part that is cut off on a full disk looks the same. So such a part only counts once FFmpeg goes on to the next or ends well.
- **No request for a part may be answered with a 503 for ever.** Whatever goes wrong with FFmpeg has to end in `run_failed`, which tries once more and then ends the playback session with a reason. That includes one that makes nothing for a minute while someone waits.
- `files.keyframes` and `files.sound_ms` are filled when a film is first played. A trigger empties them when the file's size or time changes, and what was found in an older version is never written. Looking for either takes a turn (`keyframes::Turns`): a few files at once, and each only once however many ask.
- `Tracks::sound` is the main sound of a file, and not always the one that is heard. `files.sound_ms` is about the main one only: the lengths of the others are in `SoundLengths` in memory. A film with more than one sound is never played as it is: by itself Chromium plays the one that the file prefers, Firefox the first, and Safari on an iPhone the one in the language of the phone.
- Every part needs some sound, or silence. No browser starts a film whose first part has none, though the playlist says that it has sound. So one that begins more than about a second late is never copied: `keyframes::sound_length` says that it ends a moment before the film.
- The picture stays as it is only when `keyframes.rs` finds where to cut it. ffprobe has to find some of the same keyframes, and each must be one that a player can start at: after a jump to an "open" one, Chrome stops with an error.
- One task has each conversion (`Work`), and nothing else touches its FFmpeg or its files. Ask it with `Conversions`. It ends by itself when its pass does (it looks every 3 seconds, which is no use of the pass), and after 90 seconds without a request. The next request starts it again, above the limit too, but never more than twice as many, and only with room on the disk. Otherwise that request is refused, the playback session goes on, and `getPlayback` says why in `refused`. Every start of FFmpeg opens the film with `titles::open_again`.
- A conversion may only be started from an async task, never from a blocking thread: the system ends FFmpeg together with the thread that started it.

## Libraries and titles

- **Who may see a title** is said once, in `select_titles!` in `titles.rs`, and every query for a person starts with it. A hidden title gets the same answer as one that isn't there. A new route goes in `ROUTES` or `LISTS` in the test `a_hidden_title_is_hidden_on_every_route_like_one_that_isnt_there`, which fails until it is.
- A file is always of a title in its own library. The database refuses anything else, and so does a restore: who may see the title may play the file.
- **A file is only opened with `open_path`**, which looks at what it opened and not at the path. `files.path` can be made up, and anyone who may write in a media folder can put a link there. FFmpeg gets what is open, never the path: see "FFmpeg". What was read from the database a while ago is opened with `open_again`: another film can be at its path by now.
- A folder comes only from an admin, and is saved with its links followed. After a restore only those that this machine had already, for the same library, are `confirmed`. Nothing in any other is read until an admin confirms it with `confirmFolder`: `changeLibrary` leaves the folders that a library has as they are.
- Look at a folder before a change begins, never in it: a disk can take any time to answer, and every other write waits.
- After changing `files.missing_since`, call `group` in `scan.rs`. After changing `titles.name` or `part`, write `sort_name` and `search_name` again.
- A film in parts (CD1, CD2) is a title for each part, with the same name and its number in `part` and in `key`. Never merge titles with different parts, also when they are the same film at TMDb.
- **Series, seasons and episodes are titles too** (`titles.kind`). Everything about who may see one, pictures, playing and places is as for films, so a query over `titles` has to say which kinds it means. The age rating is the series' alone: `select_titles!` reads it from there. `season` 0 has the specials, and the season without a number the videos whose names say none.
- **What comes next** is `go_on` in `series.rs`, and goes by `progress.seen_at`: when someone last watched an episode, or marked it. A short look doesn't change that. Specials are only followed by specials, and after the last one the series goes on where it was.
- Say that something changed with `titles_changed` and `libraries_changed` in `live.rs`, as often as you like: each goes out at most once a second. `progress_changed` goes out at once, and only to that person.
- **Keep a picture with `pictures::keep`** and nothing else, in all of `Picture::widths`. It checks the picture, writes the files, sets the title's column and which file it is from, and only then removes the one before. `Source` says where it comes from: one from a file never takes the place of TMDb's, and is only for the title that this file is of by then. For a series it is a file of one of its episodes. It goes when that file goes to another title. One from TMDb is only for a title that is still that film. Its file name comes from `picture_file`, because its title's ID and its version can be made up too.

## Finding films

- `look` in `scan.rs` goes in four steps: read all folders, compare that with the database (`Plan`), look into what is new or changed, and save what is gone. Only the third takes long, and it saves about once a second, so films appear meanwhile.
- **Never call a file gone on doubt.** Only what a folder that was read to its end doesn't have is gone. A folder without any video, one that can't be read, and one that is another folder at the end of the look than at its start (`which`) are offline, and then nothing in them changes.
- **Never call a file broken on doubt either.** One that changed while it was looked into, or that ffprobe can't read and was written to in the last minute, isn't saved, and another look follows a minute later. One without a fingerprint couldn't be read at all, and every look tries it again. So does it with one without `files.broken_by`: only "unreadable" names the FFmpeg that says so, and counts until there is another one or an admin asks for a look.
- Everything that waits for a disk in a look, or to take a picture, goes through `ask_disk`, with a time limit. A read that hangs can't be ended, so nothing more is started for that folder until it answers. Begin the work inside what you hand over, never before: each one that hangs keeps a thread.
- A folder is opened first and then read through what is open (`read_folder`), if it really is at its path. Since the folder around it was read, someone can have put a link there.
- An admin can remove a library or a folder during a look: `save_seen` looks again whether the folder is still there, in the same write.
- `names.rs` only reads names, never a disk. A new way to name a film goes in the table `NAMES` there first, and one to name subtitles in `SUBTITLES`. Its patterns know no upper case but A to Z.
- Subtitles beside a film are in `subtitle_files`, one line for each video they belong to. `save_beside` in `scan.rs` compares them for every video that is where it was, without looking into it, and for each one that is saved. The rules for doubt count for them too: what is in a folder that is offline or couldn't be read stays. `languages::read` takes thousands of codes with three letters, and many are words: so in a file's name only those in `LONG_CODES` count, and those that also have one with two.
- **Which files are one title is said once, in `group` in `scan.rs`**, and the rule is its comment. It works with what `names.rs` read, which is kept with each file, because that depends on the files beside it too. Call it after any file came, went, returned or got another name (`name_file`), and after `forget`. A look leaves it out when no file changed (`GROUPED`), so a change that is made elsewhere and not grouped can stay wrong until one does or the server starts again. Never put a file in a title yourself: only `merge` in `tmdb.rs` does, for two titles that TMDb says are one film.
- For a library of series `group` calls the one in `group_series.rs`, with its own rule. `files.known_key` is then the `series_key` it had when it was put in its series. After a change of what may stay, let `series_are_the_same_whatever_happened_before` run with many more seeds.
- A new way to name an episode goes in `NAMES` in `episodes.rs` first. In doubt it says no number: two files with the same one are one episode, and people see only one of them.
- `files.known_key` and `known_id` say which film the information of its title is about. As long as they are what its name says, all of it stays. Otherwise it can be about another film, and an age rating of another film must not stay: `group` takes everything away and asks again. So when you change what may stay, let `films_are_the_same_whatever_happened_before` in `tmdb.rs` run with many more seeds.

## Film information

- **A wrong poster is worse than none.** `Wanted::choose` in `tmdb.rs` is the one place that says whether a film is sure, and works only with what it gets. A change there needs a line in the table in `a_poster_only_for_what_is_surely_that_film`, with made-up films: no answer of TMDb's goes in the repo.
- `titles.tmdb_id` comes from the name of a file as long as `match` isn't `matched`, and from TMDb after that. It is asked for first either way. A film is only sure when TMDb gave its details, and not only a line in a search.
- `titles.tmdb_at` is written last, after the pictures: until then a stop makes the server ask again. None means "ask now", whatever else is there. So `tmdb_got_at` says how old what is there is, and nothing but new answers changes it.
- `titles.rated_for` is the country of the age rating. Ratings of another one go at every start, before anyone is answered (`follow_country`), so none may be written without it. One without it or without `tmdb_got_at` goes too, because it would never be asked for again.
- IDs of films and of series are different numbers at TMDb: never compare a `tmdb_id` without the `kind`.
- A season is asked for as a whole, with all of its episodes. Whoever adds an episode or gives it another number sets the `tmdb_at` of its season to none, and asks for the job. It is written last, and only if the episodes are still those that were asked about.
- When TMDb no longer has a film, `drop_match` gives the title its file's name back, takes apart what only TMDb had put together, and then asks for that name.
- Two titles can become one at any time, in one write (`merge`), and two series with all of their seasons and episodes. A new table that names a title has to be in it, and in `leave` in `scan.rs`, where files go from one title to another: `progress::bring_along` is called in both. So don't keep the ID of a title in memory over a wait without looking whether it is still there.
- A look can give a title the name of another film while TMDb is asked. So whatever comes from TMDb is written only if `Due::is_unchanged` says so, or for as long as the title has that film's ID.
- What goes wrong is a `Refused`. `Useless` is an answer about this one film, which then counts as asked, so that it doesn't come first again at every run. `Silent` and `Blocked` can be about all of them: five in a row end the run, and the next one begins with the other films.
- Every request goes through `Tmdb::send`: 4 at once, 40 a second, as long a wait as TMDb says, no redirect, a limit on size. Its errors have no address, because the short key is in it. The key goes to `api.themoviedb.org` only.
- In tests the addresses lead nowhere. Hand in a stand-in's, as `Stand` does. The program in `e2e` and the scripts has the real ones, and asks as soon as someone sets a key of the right form: never do that there.
- A country in `ratings.rs` gets only ratings whose age its own rules say. One that isn't there counts as no rating, and hides the film from people with a rating cap.

## FFmpeg

- **Start `ffmpeg` and `ffprobe` only with `Ffmpeg::command`**, with a film from `titles::open_path`. It hands over what is open as standard input, called `file:/proc/self/fd/0`: jumping works, and it doesn't matter what is at the path by then. It allows only files and only the formats in `FORMATS`, because a "film" can be a playlist that names other files. A new format goes there only if it can't name another file. A file with subtitles goes through `Ffmpeg::read_subtitles`, which allows only the formats of those: a film may never be a text file, and what is beside it may be nothing else. Give it UTF-8, as `as_utf8` makes it.
- It has no environment, a process group of its own, a low priority and a limit on memory, and is killed when it is dropped. You limit the time, and how much of its outputs is read. Never log these: they can have names from inside the film.
- Each thread counts 2 MiB for its stack and more for its pictures, and FFmpeg takes one for each processor. So set `-threads` for the film and for the result, and `-filter_threads`. Measured with a 4K 10-bit HEVC film: ffprobe needs less than 64 MiB, and converting it from HDR to 1080p with 4 threads takes 0.9 GiB. A conversion may take 512 MiB and 256 MiB for each thread.
- HDR and other wide colors become normal ones with `normal_colors`.
- What converting needs beyond a plain FFmpeg goes in `FILTERS` or `ENCODERS`, so that an incomplete one is a warning at the start and no failure in the middle of a film.
- A test server has no FFmpeg, whatever is on the machine. `TestServer::with_ffmpeg` has the one from `scripts/ffmpeg.sh`, and `testing::run_ffmpeg` makes films with it. Without it such tests fail, and never skip.

## Backup and restore

What it does for people is in [docs/backup.md](docs/backup.md).

- **A new table** goes in `TABLES` in `backup.rs`, with whether a backup holds it. Sign-ins, passes, links and keys never do: `false` also empties the table at a restore. A test fails until it is there, and a table that isn't listed stays out.
- **New files** go in `FILES` in `backup.rs`. A restore takes these names only, in this order.
- **A new column of the access record** goes in `Line` in `record.rs`, and `narrow` in `restore.rs` applies it: a person gets only what both sides allow. The test `every_column_of_the_record_counts` fails until both are done.
- **A new key or certificate** never goes in a backup. It goes in the folder `secrets`, with `save` in `https.rs`, which a restore leaves alone. If a person has to type it in again on a new machine, the backup's manifest says that there was one, and `TypeAgain` in `restore.rs` puts it in the plan.
- There is one way to restore: `prepare`, `decide` (writes `ready.json`), and `finish` at the next start. The command, the page for a new server (`Restore.svelte`) and `/v1` all take it. The table at the top of `restore.rs` says what each start does with what it finds. A check can take longer than a request may, so `prepare_for` answers without a plan after 20 seconds and whoever asks again joins the same check. `Stage` says how far it is, and `Progress` also which attempts want it: cancelling one of several leaves it to the others. A stop ends the unpacking, but waits for a backup that is being made. `Undecided` holds the work folder and its lock: dropping it removes the folder, so never remove it yourself. Put `step("...")` after anything new that writes to disk: a test kills the program at every step.
- A command opens the database with `db::open_existing`, and as long as it has it open no restore swaps the data. So close it before you ask a question, and open it again after. Only `rustfin restore` keeps it: nobody else can restore then anyway.
- Others may write in the backups folder. Make files there with `backup::new_file`, which follows no link, and read them with `backup::open_plain`, which waits for no pipe.
- Applying the record writes the `access_record` table itself. That is the only place that may.
- Everything in a backup file can be made up. Check the structure of its database before you read from it.

## Adding a setting, a kind of activity, a job or a warning

- **A setting:** a field in `settings.rs`, a line in `KEYS` there, and a row in the table in `README.md`. In `KEYS`, `None` keeps it off `/v1`: for a path, a program, and whatever can cut an admin off. Otherwise say what it takes. It counts from the next start, and `/v1` says so. It stays with the machine at a restore unless it is in `MOVING` there.
- **A kind of activity:** a name in `What` in `activity.rs`, given to `Change::save`. Never rename one: old lines have it.
- **A job:** `jobs.start` in `main.rs`. Admins then see it and can start it. Never rename one either, or it forgets when it last ran. When something new should end the wait after failures, ask for a run with `jobs::want`, in the same write as what is new. The wish stays until a run begins for it, also when an older run fails after it and over a restart. In the running server, `start_wanted` begins it at once.
- **A warning:** a variant of `Warning` in `self_check.rs` with its `message`, found in `warnings` there, or in `SelfCheck::new` when it can't change before the next start. Add a row to the table in `README.md`, and a test for when it appears and when it goes away. One that never goes away teaches people to ignore all of them. The message says what is wrong and how to fix it. It goes in the log too, so it has no names, addresses or secrets: names go in the fields. If the code that finds it has to log it right away, it logs the same message, and the kind goes in `is_logged_already`.

## Requests to the internet

The server makes one by itself: the look for updates. With a key for TMDb it also asks TMDb (see "Film information"). With a name and a token for HTTPS it also asks the DNS host, Let's Encrypt and `1.1.1.1`, and with outside access `1.1.1.1` and the router at home. When a device that may be outside opens an outside check over IPv4 it asks `1.1.1.1` too. In unit tests `has_seen_ipv4` says the answer. A test of the real program outside the made-up homes can't come from outside: over IPv6 that takes a machine with a public IPv6 address. So `outside.e2e.ts` makes up the server's answer. No test may start the program with outside access `on` or `by_hand` outside the made-up homes: it would ask the real router. All addresses are fixed in the code and never a setting, and `README.md` says what others can see. Every test and script that starts the real program sets `RUSTFIN_UPDATES__CHECK=false`, or puts a stand-in in `HTTPS_PROXY`, so that none calls GitHub. Only the check of the image in `docker/smoke.sh` does, to see that its certificates work.

## HTTPS and DNS

- **Records at the DNS host** go through `Dns` in `dns.rs`. `keep` gets the whole list of what should be there: it makes what is missing, and only when all of that worked removes ours that aren't on it. It looks first, and refuses with `NameTaken` when something there isn't ours. Ours is only the exact record in `dns_records`: DNS host, name, kind and content. After a change, `add` looks whether the record is there and `remove` whether it is gone, because the library takes some refusals for a yes. One that isn't, or that `keep` doesn't find, comes off that list. What the owner handed over (`take_over`) stays until its name is on the list. Never call the library's `set_rrset`: it deletes what others made, also since we looked.
- What goes wrong is a `Problem` in `https.rs`, with a sentence that says what to do. What Let's Encrypt said goes in `Trouble`, on one line. Of what the DNS host answered only the status and the code do, because its words can repeat the token. `Trouble` is for the log and the list of jobs, never for an answer or a warning. Its text begins with the problem's message, and a start knows the problem by that until the job runs again. What the jobs go by is in `goes_by`: when that is something else at a start, the old problem doesn't count and the job runs at once.
- `Outside` in `outside.rs` says which names are the server's own, the address links start with, and what the name `leads` to. `wanted` in `https.rs` makes the DNS records from that. `Visitors` never gets that address: only `http.public_address` makes a visit on the plain port count as HTTPS.
- `place` in `outside_check.rs` is stricter than `Visitor`: it only says "outside" when it is sure. Use it for nothing else. What keeps strangers out takes `Visitor::place`.
- A request that came through the HTTPS port has `OverHttps`. Ask `Visitor::https`, which also knows about proxies.
- `check-https.sh` runs the program as it is. Never add a setting or a variable only for a test: change what is around the program, as its names, addresses and trusted certificates.

## Outside access

- Only `outside.rs` asks the router for something, through `router.rs`. Everything that is open, or may be because an answer got lost, is in `outside-access.json` **before** the router hears of it: `Opening::renew` calls `write_down` right before each request. A crash or a stop may never leave an opening that nobody knows.
- Never say "closed" or drop an opening from the file unless the router said so or its time is over. Each one has an end: never ask for one without, or for more than an hour. What a router opens for longer than that, or for less than 10 minutes, goes back at once (`only_as_asked`, `only_as_long_as_asked`), and if it can't, the file has the router's own end. What is over is not in use either (`forget_over`).
- A port is only closed when it is ours. When the router's list doesn't tell, `ask_whose` asks for ours again.
- When the file can't be read, `unknown_until` says how long something may be open that nobody knows.
- Only a clear no means that the router did nothing (`Refusal::is_no`). After silence, a connection that breaks off or an answer that makes no sense, the port may be open. A slow router can even open it after it answered that nothing is open, so for a minute after an unclear answer over UPnP its "closed" doesn't count.
- A stop waits until the router has answered what it was asked already (`asking` in `Outside`), and only then closes.
- An opening's time is measured by a clock that nobody sets (`ends`), as long as the program runs.
- `public_ipv4` is only the home's own address. `seen_ipv4` is what the internet sees, which others can share.
- Two openings for the same port on the same line are one on the router, so `State::unused` leaves out what is beside the one in use.
- What has to be true before anything is opened is in `Outside::missing` and `Outside::dns_is_right`. The first also counts while a port is open.
- By hand the router gets no UPnP, PCP or NAT-PMP request. `made-up-home.sh` counts them.
- A stop closes the port beside the requests and jobs that end, within 8 seconds. The DNS stays as it is, and after a start the name leads where the file says until the job has looked.
- A new rule needs a case in `made-up-home.sh`: write a function and add it to the list at the end of the script.

## Adding a screen

1. Write `web/src/lib/screens/<Name>.svelte`. `Frame.svelte` gives it the title, the page's name and the column. A page for someone who is signed in puts `TopBar` in its `bar`.
2. Name it in `screens.ts`.
3. Add its address: a folder in `src/routes/(signed-in)/` like `account/`, with only the name of the screen in it. That folder sends everyone else to the sign-in page and back. Only a page that works without signing in goes beside it.
4. Add each text to `messages/en.json` and show it with `m.the_key()` from `#messages`. Never put words in a `.svelte` file, also not in `alt`, `title`, `placeholder` or `aria-label`.
5. Take every color, font and size from `theme.css`. No `style="..."`: the page policy blocks it. Use a class or `style:`.
6. Use real links, buttons and fields. In the TV layout the arrow keys find those by themselves, plugin panels included, but not inside a shadow root.
7. Talk to the server only through `ask((client) => client.theCall())`. It throws a `Problem`, whose `message` is ready to be shown, and when the server wants the password again it asks for it and goes on by itself. `new Loaded(...)` shows a list and loads it again after missed updates. A list that needs the password waits for a press, and loads again with `ask(..., true)`, which never opens the dialog: `Invites.svelte` does. What changes while someone looks at it `follows` a live event: `new Loaded(call, "libraries_changed")`. Pass on the options that `call` gets, or a page that is left open keeps a profile open for good. Never show a status or a code.
8. Put fields in `Form` and `Field`: they show what went wrong, how long to wait, and which field to correct. A command in a text goes between backticks. A form that closes once the server said yes does that with `ifStillOpen`: by then it can be open again for something else.
9. What can be done with one thing in a list goes in a `Menu`, and what takes it away has the class `danger`. When a button goes away with what it changed, put the focus on the heading of its section. When a page goes on to its next step, give its `Frame` another title: the focus then goes there by itself.
10. Add the screen and its dialogs to the accessibility and narrow phone tests in `e2e/`. To show that a late answer changes nothing, hold it back and wait with `dealtWith`, never for a time.

Films on screen:

- The wall has only the rows around what is in sight, so every tile has to be as high as the others: room for two lines of the name and one more, and `aspect-ratio` for the picture.
- What is above the wall may only change its height through `measure` in `Films.svelte`, which keeps the films in sight where they are. The first time, the wall waits for the row "Continue watching" (`wall.open`), or the films would move away from under a finger.
- Words over a film's picture stand where it has faded into the page. A white picture is the test: 4.5 to 1, or 3 to 1 for a name in the large size.
- A film is played by the browser's own player. Safari and every browser on an iPhone play HLS themselves, the others with hls.js, which only `player.ts` loads. Its worker is a file of ours, so the page policy needs `blob:` for `media-src` only.
- When a player fails, ask `getPlayback` before saying anything: after a long pause the film goes on by itself with a new pass. hls.js gets a 503 for a part that isn't ready and asks again by itself, but a 404 means that the pass has ended, and a 409 that this part can't be converted right now: its code says why, which only hls.js hears. Leaving the page stops the playback session, also when the tab closes.
- **Where someone is in a film** is what the player says only once it has a picture there (`remember` in `Play.svelte`): before that, a converted film is at 0. `Places` sends it, one at a time and in whole milliseconds, because the server refuses a stop with any other number, and then stops nothing. Before another sound the place is saved first: the new playback session takes the next one for old when the person's place was changed after it began.
- Subtitles are lines that the page adds to tracks of its own (`addTextTrack`), so the browser's menu has them too, also in an iPhone's full screen. Such a track can't be taken away again: a new pass uses the same ones. Safari switches them off while a film loads, so what is on is set after `loadeddata`, and until then a `change` of the tracks isn't someone's choice.
- `subtitles.ts` is the only file that calls the server without the toolkit, because the address belongs to a pass. It has one request at a time, asks again from where the viewer is and not from the last line, and takes away the old lines once the first new one is there, so that none is there twice. Text from a subtitle only ever goes into a `VTTCue`.
- TMDb's notice is word for word what its terms ask for, and its logo is their file, unchanged. Both stay on the page with the key and on the About page.
- **What stays in memory beyond its screen and is about someone** goes with `forgetWithThem` in `session.svelte.ts` when they do, or when they may see less than before, answers on their way included, as the wall and every `Loaded` do. `ask` drops what comes back after someone has gone. An address with a film or a search in it is theirs too: only the same person goes on there.
- **The next episode plays in the same `<video>`**, which stays on the page as long as someone goes on: an iPhone lets only that one play without a press, and only then stays in its full screen ([trial 9](docs/trials/09-next-episode.md)). So `play/[id]/+page.svelte` has no `{#key}`, and `turnTo` in `Play.svelte` lets go of everything about the one before: put new state about one film there. `Player.open` leaves the old source until the new one takes its place.
- After four episodes without a touch the player asks whether someone is there. A jump or a pause with the browser's own buttons is a touch too, so tests let videos end by themselves.
- A text that is about films, series or both takes `kind` or `what` as a variant in `en.json`.
- The page handles the keys of a film before the browser's player gets them, or both jump. Those of the player's own buttons stay theirs.
- What is open over a film closes with a press beside it, which must do nothing else. Firefox's player hears a press also when the page stops the event, so `Play.svelte` puts an empty layer over the film until the click is over.
- A tile that moves in the row loses the focus, because the browser takes it off whatever is put elsewhere in the page. `Films.svelte` gives it back.
- `filmWithChoices` in `e2e/server.ts` makes a film with three sounds and with subtitles that say which second it is, and `beside` puts files with subtitles beside a film. No test listens to the sound: without a sound card Firefox gives a page none. So they check which one the server says, and that the film goes on. Only what no test film has is made up in `carry-on.e2e.ts`, in `offer`, and `holdLines` holds back the lines to send them piece by piece.
- Tests get films with `Server.addFilms` in `e2e/server.ts`, and series with `addSeries`, by names such as `Comet/Season 1/Comet S01E01.mp4`: small real files, which the server looks through. Only what would come from TMDb is written into the database by hand.

## Secrets and logs

- Hold a password, token or key in `logging::Secret`. It prints as `[REDACTED]`, and `clippy.toml` bans `expose_secret` except where an `#[expect]` says why.
- The secret of a link comes after the `#`. In the web app only `link-secret.ts` reads that part, before the router starts, and hands it out once. Never put it in an address, a message, a title or the browser's storage. A new page for a link goes in its list.
- Never log a web address, query or header: log the route's pattern. The only visitor's address in the log is that of someone who connects directly with a proxy's headers and isn't in `http.trusted_proxies`: the owner needs it to fill in that setting. Tokens start with `rf_<letter>_`, so the log writer can shorten one that slips through. The setup code goes to the console with `setup::say`, never through `tracing`. Add every new path to the log to the test in `logging.rs`.
- The console and the log files get the same lines. The files are always JSON, one line each, because `logs.rs` reads them back.
- Never log or answer with an error about the settings: it can repeat a secret from the wrong line. `rustfin health` prints it on the machine.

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

### Marking a release

Servers read the releases on GitHub to know about updates:

- The tag is `v` and the version in `Cargo.toml`, such as `v1.2.3`. Any other tag is skipped.
- **A release that fixes a security problem has the line `Security: yes` in its notes**, with nothing else on that line. Every older server then warns its admins, also when later releases don't have the line. Leave the line out of all others, or people learn to ignore it.
- A beta has a version such as `1.2.0-beta.1`, or GitHub's mark "pre-release". Only servers that run a beta hear of it. Its line `Security: yes` counts for all others too, as soon as a release after it is out that isn't a beta.
- Servers read the newest 100 releases, betas included. One that is further back is forgotten, with its line. So never publish nightly builds as releases.
- Taking a release back, or the line out of its notes, ends the warning after the next look, within a day.

### Rollback

Undo a change by reverting its squash commit on `main` in a new pull request.
