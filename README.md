# Rustfin

**Press play on your own terms.**

A Jellyfin alternative, written in Rust.

[![CI](https://github.com/rustfin/rustfin/actions/workflows/ci.yml/badge.svg)](https://github.com/rustfin/rustfin/actions/workflows/ci.yml)

Rustfin will be a media server you run at home for your own movies and shows. The first app is a web app for your browser and phone. Rustfin will have its own documented app connection, so anyone can build an app for it. Plugins will run sealed off from the rest of the server. A move-over tool will help you switch from Jellyfin. Rustfin will not work with Jellyfin's apps.

## Status

Early groundwork. The server starts, and has pages to set it up, sign in, invite people and manage them, add folders with films and series, and watch those. It gets posters and descriptions with a TMDb key of your own, and converts what a browser can't play.

- The plan, stage by stage: [plan diagrams](docs/plan/rustfin-plan-diagrams.html). GitHub shows that file as code, so [view it as a page here](https://html-preview.github.io/?url=https://github.com/rustfin/rustfin/blob/main/docs/plan/rustfin-plan-diagrams.html).
- What we're working on now: the [public board](https://github.com/orgs/rustfin/projects/1).
- Decisions so far: [docs/decisions](docs/decisions/).

## How to help now

- Bug reports and ideas are welcome. [Open an issue](https://github.com/rustfin/rustfin/issues/new/choose).
- Code contributions are not open yet. See [CONTRIBUTING.md](CONTRIBUTING.md).
- Found a security problem? Report it privately, as [SECURITY.md](SECURITY.md) explains.

## Run it

For developers only, until the first release. You need [Rust](https://rustup.rs), a C compiler and [Bun](https://bun.sh), on Linux.

```bash
bun install && (cd web && bun run build)   # the web app, at http://localhost:8420
cargo run                              # start the server on port 8420
curl http://localhost:8420/health      # {"status":"ok"}
cargo run -- health                    # the same check as a command: exit code 0 or 1
curl http://localhost:8420/v1/server   # what an app sees first
cargo run -- setup-code                # show the setup code again
cargo run -- recover-admin alex        # let an admin back in, or make the first one
cargo run -- backup                    # make a backup, see docs/backup.md
cargo run -- https                     # set up HTTPS at home, see docs/guides/https.md
cargo run -- outside-access on         # let people in from outside your home, see docs/guides/outside-access.md
cargo run -- outside-access check      # see on a phone whether that works
```

**First start:**

1. Start the server. In Docker, attach a folder or volume to `/config` first, or everything is lost with the container. The log says so if you forgot.
2. The console shows an address and a setup code. Open that address in a browser. `rustfin setup-code` shows both again (with Docker: `docker exec <container> rustfin setup-code`).
3. Setup only works from your home network, at the server's IP address, `localhost`, `http.public_address`, `https.name` or, with outside access, its second name (the one with `-home`). If the server can't tell whether you are at home, `rustfin setup-code` lets you in for 15 minutes.
4. Type or paste the code, and choose a name and a password. You are the first admin, and signed in. The page then asks for the folder with your films. The menu leads to your account, with your devices and the people on the server. To start from a backup instead, follow the link under the form: see the [backup guide](docs/backup.md#on-a-new-server).
5. The code stops working once there is an admin, and setup never opens again.

`rustfin recover-admin <name>` is the way back in when no admin can sign in any more. Run it on the server's machine, as the server's user and with the same settings, also while the server runs. It asks for a new password twice, or reads it from standard input when that is not a terminal. The account is then an admin with that password, switched on, without a rating cap or a PIN, and signed out everywhere. A household can't be one: the command then names the admins there are. If there is no account with that name, it makes one. It never makes a new server: in the wrong folder it says "no server found".

Everyone else joins with an invite. An admin makes one on the page "Your account", under "Invites and reset links", with the libraries and the rating cap it gives, and sends the link. It makes one regular account and works for 7 days. For a forgotten password an admin makes a reset link with "New password" beside the person's name, which works for 24 hours. There an admin can also require a new password: that signs the person out, and keeps them out until they use a reset link. Links are shown once, and work until they are used or cancelled. A newer reset link or a new password ends a reset link, and links end when the admin who made them is switched off, removed or no longer an admin. Set `http.public_address` if people should be able to use them from outside. Without it, a link starts with the address the admin has open, and only works at home. At `localhost` the page then makes none, because that is another machine for everyone else.

A link's secret comes after the `#`, which browsers don't send to a server. The page takes it out of the address as soon as it starts, and keeps it only until it is left or loaded again: then open the link again. The browser may still have the first address in its own list of visited pages. An app can do all of this through `/v1` too.

`rustfin outside-access check` shows whether people get in from outside. It prints a link, in a terminal also as a QR code. Open that on a phone with Wi-Fi off. The page and the command then say whether the phone came from outside, and whether it used IPv4 or IPv6. Only a visit from outside uses the link up. It works for 30 minutes, and a newer check ends it. It needs outside access or `http.public_address`, so it also checks a reverse proxy. A device with an address from `100.64.0.0/10` or a private one of Tailscale's never passes: the server can't tell where it is. Neither does one that comes over IPv6 to a server in Docker without host networking. Over IPv4 the server has to know your home's own internet address at that moment, because some routers show devices at home with it, so it asks `1.1.1.1` for it. More in the [guide](docs/guides/outside-access.md#check-it-on-a-phone).

Several people can share a TV through a household. An admin adds one through `/v1/households`, with a name and a password of its own, and puts people in it by changing their accounts. A device that signs in with the household's name shows who is in it, and someone picks who is watching. The household itself never watches. It works through `/v1` for now: the web app only says that it can't show the profiles yet.

- Someone with a rating cap has a kids' profile, which doesn't need a password. In a household with one, everyone without a cap needs a password, and their profiles ask for it each time they are opened. An admin's profile always asks.
- A PIN is quicker on a TV: 4 to 8 digits, for an admin at least 6. People set their own, after their password. It only opens their profile, and that always asks from then on. After 5 wrong ones the next has to wait, and after 100 in a row it is off until they type their password.
- Out of a kids' profile leads only the PIN or password of someone in the household without a cap. Signing the device out always works.
- A profile without a rating cap closes after 4 hours without use, at most a minute sooner.
- When you switch off or remove someone, the household's password still lets them in. A new one, through a reset link for the household, signs out every device it signed in.

`rustfin backup` makes a backup and `rustfin restore <name>` puts one back, also while the server runs. Whoever was removed or lost rights after the backup doesn't get them back. The [backup guide](docs/backup.md) says how, what is in a backup, and why nobody else should reach the backups folder.

An admin's password has at least 15 characters, everyone else's at least 8, and neither may be easy to guess.

An app or script can use an API key instead of a password. Its owner makes one through `/v1/me/api-keys`, and it is shown once. A key acts as its owner, as they are at that moment, but only for: who they are, their libraries and the titles in them, how far they are in those and which they watched, their own settings, live updates, playing titles and, for an admin, listing and starting jobs, seeing whether there is an update and how HTTPS and outside access are doing, and seeing and stopping what is being played. Everything else needs a sign-in.

Playing works through `/v1` too. An app starts one with `startPlayback` and gets an address with a video pass in it, which a player, TV or Chromecast can open without signing in. Whoever has that address can watch that one title until the pass ends: when the person stops, signs out, leaves their profile or may not watch it any more, after 2 hours without use, and after 24 hours at the latest. The server sends a file as it is when every browser plays it: MP4 with H.264 up to 1080p, and AAC or MP3 sound. It converts all others while they are watched, with FFmpeg: only the sound or the kind of file when the picture is fine, and otherwise the picture too, to H.264 at 1080p or less, with HDR turned into normal color. Sound that is converted becomes AAC in stereo. When the picture stays as it is, so does the usual AAC and MP3 sound with up to six channels, such as 5.1, if it goes on from the start of the film to its end. Any sound track of the film can be picked. Without a pick it is the one in the person's language, and never a commentary, or a description for people who can't see, when there is another. Which one a browser plays by itself depends on the browser. So the server converts at least the kind of file when a film has more than one. The server saves for each person how far they are in a film, so that they can go on from there on any device, and keeps that as long as it remembers the film. The first minute doesn't count, or the first twentieth of a film under 20 minutes, and in the last twentieth a film counts as watched. After an episode of a series the web app goes on with the next one by itself, and asks after four in a row whether someone is still there. `listStarted` has each series once, with the episode to go on with. A film sent to a Chromecast goes on when someone else is picked on the phone it came from. Admins see who is watching what through `/v1/playback`, and can stop it. If you use a reverse proxy, keep addresses that start with `/s/` out of its log, because they hold the passes: the [guide](docs/guides/reverse-proxy.md) shows how.

**Films.** The server looks through the folders of its libraries when one is added or changed, when an admin asks, and every hour. It only reads there. What it knows about a film comes from the names of the file and its folder:

- Best is `The Matrix (1999)/The Matrix (1999).mkv`. The folder can be left out, and names such as `The.Matrix.1999.1080p.mkv` work too. The year keeps films with the same name apart. Without one, only files in the same folder are the same film.
- Several files with the same name and year are one film, such as a 1080p and a 4K copy. What is behind the year doesn't count.
- With `{tmdb-603}` or `[tmdbid=603]` in the name of the file or its folder there is no doubt which film it is. Files with the same name and year but different IDs are different films. Each one without an ID is then a film of its own, until TMDb is sure which it is. If only one ID is there, they are all that film.
- A film in several files has `CD1`, `Disc 1` or `part1` in each name. Each part is shown by itself.
- Trailers, samples and extras aren't shown. Nor does the log name them, so look here when a film is missing. In all of these, big and small letters are the same, and `.`, `_` and `-` in the name of a folder count as spaces:
  - Everything in a folder called `Trailer`, `Trailers`, `Extra`, `Extras`, `Special Features`, `Featurette`, `Featurettes`, `Behind The Scenes`, `Deleted Scenes`, `Bonus`, `Sample` or `Samples`. The same for `Interviews`, `Scenes`, `Short`, `Shorts`, `Other` and `Others`, but only inside another folder.
  - Files that are called only `trailer` or `sample`, start with `sample-`, or end in `-trailer`, `-sample`, `-featurette`, `-behindthescenes`, `-deleted` or `-deletedscene`. A number may follow, as in `-trailer2`.
  - Files that end in `trailer` or `sample` after a space, dot or `_`, that start with `sample` before one, and files that end in `-interview`, `-scene`, `-short` or `-other`. These can be the names of films too. So they are left out only behind a year or something like `1080p` (not the ones that start with `sample`), or in the folder of a film with another name: `Free Sample.mkv` and `The.Big-Short.mkv` are films. The last four are also films behind something like `1080p`, because who released a film can be called `OTHER`, and when nothing but `-` joins the words, as in `The-Big-Short.mkv`.
- **Subtitles** beside a film are found too: `.srt`, `.vtt`, `.ass` and `.ssa`, up to 10 MiB. Best is the name of the film's file with the language behind it, as in `The Matrix (1999).en.srt`. When the folder has only one film, any name will do, as in `English.srt`. They can also be in a folder `Subs`, `Sub` or `Subtitles` beside the film. `forced`, `sdh` and `cc` in the name count, and so does `hi` beside a language: alone it is Hindi. The rest is shown as their title. Any usual encoding will do.
- Left out as well: hidden files and folders, everything behind a link, names that aren't UTF-8, and copies of discs (`BDMV` and `VIDEO_TS`). The log says how many links, such names and discs there were.

**Series.** They have libraries of their own: whoever adds one picks films or series, and that stays. Best is `The Comet (2008)/Season 1/The Comet S01E02.mkv`. The series is what the folder is called, and otherwise what the file says.

- `1x02`, `s1 e2` and `Season 1 Episode 2` work too, and so does `02 - The Name.mkv` in a folder for a season. Without a season it is the first. The words for season and episode can also be Dutch, French, German, Italian, Portuguese or Spanish, for example. Folders such as `The.Comet.S01.1080p.WEB-DL` are fine.
- `S01E02E03` and `S01E02-E03` are two episodes in one file. They are shown and played as one.
- Season 0, or a folder called `Specials`, holds the specials.
- **A file whose name says no number, or not clearly, is under "Other videos"** of its series, by its own name. The server never guesses: two files with the same number are one episode, and only one of them would be seen. That goes for `102` alone, for halves such as `CD1` and `CD2`, and for a number in the name of a day.
- Series with the same name need the year, as films do. All files with one name and year are one series, in whatever folders they are. `{tmdb-1234}` in the name of its folder says for sure which one it is.
- Trailers, samples, extras and subtitles count as for films. A file with subtitles belongs to the episode whose name or number it has.
- A file that is moved, renamed or replaced stays the same episode, with everyone's place in it.

A file that is moved or gets another name stays the same film. If the new name says that it is another film, what was known about the old one goes. The same when the name depended on the folder and another film comes into it, and when a copy joins a film that was renamed since TMDb was asked: then the server asks again. A film whose file FFmpeg can't read is in the list too, and can't be played. The server tries that file again when it changes, when an admin asks for a look, and with another FFmpeg. One that took longer than 30 seconds to read gets another try at every look. When a file is gone, its film is hidden at the next look, and forgotten after 90 days. When a whole folder is gone or suddenly empty, nothing is forgotten: see `folder_offline` under [Warnings](#warnings).

To reach the server from outside your home, let it [open a port on your router](docs/guides/outside-access.md), put it [behind a reverse proxy](docs/guides/reverse-proxy.md) or use [Tailscale](docs/guides/tailscale.md). The first needs [HTTPS of its own](docs/guides/https.md), which also works at home alone.

Settings are optional. They go in `rustfin.toml` in the config folder, or in the file named with `--config` or `RUSTFIN_CONFIG`. A variable overrides the file: `RUSTFIN_` and the setting's name, with two underscores for the dot, such as `RUSTFIN_HTTP__PORT=9000`. A list in a variable has commas between its items.

| Setting | Default | What it is |
|---|---|---|
| `http.address` | `::` | Address to listen on. `::` is every address, IPv6 and IPv4 (only IPv4 on a machine without IPv6). `0.0.0.0` is every IPv4 address |
| `http.port` | `8420` | Port to listen on |
| `http.trusted_proxies` | none | Your [reverse proxies](docs/guides/reverse-proxy.md): a list of addresses or ranges. Only these are believed about who is asking. **List every proxy you use.** Visitors from outside can count as home if they come through an unlisted proxy that adds no forwarding header, such as `X-Forwarded-For`: the server then only sees the proxy's own address |
| `http.public_address` | none | The `https://` address people use from outside. A visit to it counts as HTTPS, unless a trusted proxy says otherwise. Invites and reset links start with it, or without it with `https.name` while `https.outside_access` isn't `off`. Needed when a reverse proxy changes the `Host` header, or changes from the web app are refused |
| `http.home_networks` | none | More networks that count as home: a list of addresses or ranges, such as `100.64.0.0/10` for Tailscale |
| `http.allowed_websites` | none | Other websites that may call `/v1` from a browser: a list of exact addresses, such as `https://app.example.com` |
| `https.name` | none | The server's own name, below a domain of yours, such as `tv.example.com`. It switches HTTPS on: see the [HTTPS guide](docs/guides/https.md). With a token for the domain's DNS the server gets its certificate from Let's Encrypt, whose terms you accept by setting this |
| `https.port` | `8421` | Port for HTTPS, at the address in `http.address`. If it isn't free, the server goes on without HTTPS. `0` is refused |
| `https.dns_host` | `cloudflare` | Where the domain's DNS is: `cloudflare`, or one that nobody has tried yet: `bunny`, `desec`, `digitalocean`, `gandi` or `hetzner` |
| `https.certificate`, `https.key` | none | Files of your own instead of a certificate from Let's Encrypt, in PEM form. Set both. New ones in the same place count within the hour |
| `https.home_address` | found by itself | This machine's IPv4 address at home, where `https.name` should lead. Set it in Docker, unless you use host networking |
| `https.outside_access` | `off` | `on`: the server asks your router to let `https.port` in, so that people can reach it from outside your home. `by_hand`: you open that port on the router yourself, and the server asks the router for nothing. Both need `https.name`, and use a second name beside it: `tv-home.example.com` for `tv.example.com`. `rustfin outside-access on`, `by-hand` or `off` sets it too. See the [outside access guide](docs/guides/outside-access.md) |
| `films.country` | `US` | Whose age ratings count, as the two letters of a country, such as `DE`. A film or a series without a rating there that the server knows gets the one from the United States. After a change the age ratings of the country before are gone at once, and the server asks TMDb about all films and series again. Until it has the answer for one, and as long as there is no key, people with a rating cap don't see it |
| `folders.config` | `~/.config/rustfin` | Database, settings, secrets and logs, and the data that the last restore replaced. Must be on a local disk |
| `folders.cache` | `~/.cache/rustfin` | Files that can be made again |
| `folders.transcode` | `~/.cache/rustfin/transcode` | Converted video, for a short time: up to three minutes of each film that is being watched, which is mostly less than 200 MB, and can be 1 GB when the picture stays as it is. The server keeps it in the folder `playing` in here, and empties that at every start and stop, so never let two servers share this. While less than 2 GiB is free no conversion starts, also not for someone who goes on after a long pause. They can try again once there is room |
| `folders.backups` | `backups` in the config folder | Backups, and a copy of the list of who may do what. Better on another disk: see the [backup guide](docs/backup.md) |
| `log.format` | `text` | `text` or `json`, for the console. The log goes to standard error. The setup code goes to standard output, with `json` as a line of the same form |
| `log.level` | `info` | `error`, `warn`, `info`, `debug` or `trace`, for Rustfin's own lines. Other libraries stay at `warn`, because below it some write private data |
| `playback.conversions` | one for every 4 processor threads | How many films the server converts at once, from 1 to 100. Whoever presses play above that is told to try again later. Nobody who is watching is stopped, so when people go on after a long pause, or to another film or sound, it can be more, up to twice as many |
| `playback.threads` | `4` | How many threads each conversion gets, from 1 to 64. It uses twice as many to read the film, which matters after a jump |
| `updates.check` | `true` | `false`: never look for updates, see "Updates" |
| `ffmpeg_path` | the first `ffmpeg` in `PATH` | The full path of the FFmpeg program (also `FFMPEG_PATH`), version 7.1 or newer, with `ffprobe` in the same folder. The server looks for them at every start. Without good ones it starts all the same, warns, and plays only what needs no converting. The Docker image has its own |

For a TV, open the web app once with `?layout=tv` at the end of the address. That browser remembers it, and `?layout=normal` turns it off again.

Admins can see all settings through `/v1`, and change those that are safe to change from a distance: not the address, the ports, the folders, the certificate files and `ffmpeg_path`. That edits the settings file and keeps its comments, except the one right above a setting that is taken out. Every change counts after a restart, which an admin can also ask for through `/v1`.

The log goes to the console and to `logs` in the config folder: one file a day in UTC, as JSON, with the newest seven kept. Admins can read it through `/v1`.

Folders are full paths. The defaults follow `XDG_CONFIG_HOME` and `XDG_CACHE_HOME`.

The app connection is described in [api/openapi.json](api/openapi.json). A running server has the same file at `/v1/openapi.json`, and `rustfin openapi` prints it. To use it from TypeScript, there is a [toolkit](toolkit/README.md).

### Warnings

The server looks for weak spots in how it is set up. Admins see them through `GET /v1/warnings`. The log has the same sentences: all of them at every start, and a new one within the hour. Each goes away by itself once it is fixed, and those marked with * at the next start.

| Warning | What to do |
|---|---|
| `backups_on_same_disk` * | Set `folders.backups` to a folder on another disk: see the [backup guide](docs/backup.md). The server only looks at its start, so restart it when a disk is attached or lost later |
| `copy_is_behind`, `copy_is_newer` | See "The access record" in the [backup guide](docs/backup.md) |
| `data_will_be_lost` * | The config folder is inside the container. Attach a folder or volume to `/config`. Docker set to keep containers on btrfs or zfs looks like a normal disk, so there this warning is missing |
| `data_on_network_share` * | The database can break on a network share. Stop the server, move the config folder to a local disk, and name it in `folders.config` |
| `weak_admin_password` | The server can only judge a password when it is set or used to sign in. That admin signs in once more, and sets a new password if the warning stays. Admins who are switched off don't count |
| `outside_without_https` | Someone came from outside over plain `http://`, where others on the way can read passwords. It can also have been a stranger who tried the address: then your server can be reached that way. Let people in through a [reverse proxy](docs/guides/reverse-proxy.md) with HTTPS, and close the way around it. A trusted proxy that uses HTTPS already has to say so with `X-Forwarded-Proto`. If it was a network of your own, such as [Tailscale](docs/guides/tailscale.md), add it to `http.home_networks`. Goes away 7 days after the last visit. Visitors the server can't place don't count, which can be everyone in Docker |
| `network_too_wide` * | `http.home_networks` or `http.trusted_proxies` has `0.0.0.0/0` or `::/0`, which is everyone. List only your own networks or proxies |
| `https_not_working` | HTTPS is set up and doesn't work, or the DNS record of its name isn't right. `problem` says why, and the message what to do. With `port_not_free` it goes away at the next start. Trouble with getting the next certificate is only in `GET /v1/https` while the one in use is good, unless you have to act: then it is about your own files or the folder `secrets`. See the [HTTPS guide](docs/guides/https.md#when-it-doesnt-work) |
| `certificate_ends_soon` | Less than a fifth of the certificate's life is left, or less than 14 days, whichever is less. The server renews its own long before that, so `GET /v1/jobs` says what goes wrong. Put new files of your own in the same place |
| `name_not_found_at_home` | This machine's DNS, mostly the router, doesn't lead `https.name`, or the second name of outside access (the one with `-home`), to the server's address. Allow both in the router's "DNS rebinding protection". The server only looks once a record it made is an hour old |
| `outside_access_not_working` | Outside access is on, and nobody gets in from outside. `problem` says why, and the message what to do. `rustfin outside-access status` also shows what the router answered. The log says it when it is found. While setup isn't finished or HTTPS or its DNS records aren't right there is no such warning: `https_not_working` says what is wrong there. See the [outside access guide](docs/guides/outside-access.md#when-it-doesnt-work) |
| `ffmpeg_missing` * | There is no FFmpeg that the server can use. `problem` says why: `not_found`, also when it doesn't start or `ffprobe` isn't in the same folder, `too_old`, or `incomplete`, when it was built without a filter or encoder that converting needs. Install FFmpeg 7.1 or newer, or name it in `ffmpeg_path` |
| `folder_offline` | A folder of a library can't be reached, or everything in it was suddenly gone, which mostly means that its disk isn't there. Its films stay in the lists and can't be played. Attach the disk, and let the server's user read the folder: the next look, within the hour, ends the warning. If the folder really is empty, say so with `confirmEmptyFolder` |
| `security_update` | Update the server |
| `update_check_failing` | No usable answer from GitHub for 7 days. `GET /v1/jobs` says why. Let the server reach `api.github.com` with HTTPS, or switch the check off. The 7 days start again after more than 25 hours without a try, as when the server was off |

### Film information

With a key of your own for [TMDb](https://www.themoviedb.org), films and series get their name, description, age rating and pictures from there, and so do seasons and episodes. An admin sets it with `setTmdbKey` in `/v1`. Get one, for free if you don't earn money with it, in your settings at TMDb, on the page "API". Both kinds there work. The server keeps it in the folder `secrets`: it is in no backup, log or answer.

- **A film only gets a description and a poster when the server is sure which one it is:** the same name (in any language TMDb knows) and the same year, or one year off. Files without a year only when very many people know the film: it has at least 1,000 votes at TMDb. If several films have the name, and the year if there is one, it is the one with at least 1,000 votes and 100 times as many as each of the others, or else none. A file that is at least twice as long as the film, or at most half as long, isn't it. When it isn't sure, the film keeps the name of its file.
- An ID in the name of a file or its folder always decides, unless TMDb has no such film. Then the name counts, and the file can become one film with others.
- Two files that turn out to be the same film become one. The parts of a film that comes in parts stay apart.
- It never asks for films that TMDb marks as adult, and never takes one.
- TMDb allows no copy older than 6 months. So the server asks again after 5, and if it can't, because the key is gone or TMDb doesn't answer, description, age rating and pictures go after 6. Then people with a rating cap don't see the film until it has a rating again.
- If TMDb no longer has a film that it had, the film gets the name of its file back, and the server asks for that name. Files that were one film only because of TMDb are films of their own again.
- For series all of this is the same, but for the length. The server asks once for each season, and never for a single episode. The age rating is that of the series and counts for all of its episodes. A series that isn't surely found keeps the name of its folder, with a picture from its first episode.
- What isn't found is asked for again every week, and what isn't sure after 5 months.

This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.

### Updates

Once a day, and sooner again after a failure, the server asks GitHub for the list of Rustfin's releases, and warns admins when a newer one fixes a security problem. `GET /v1/updates` shows the version you have and the newest one, and the job `look for updates` looks now. The server never downloads or installs anything.

GitHub sees your internet address, the time, and that a Rustfin server asks. The request has no version, no ID and nothing about you or your people. It goes to `https://api.github.com/repos/rustfin/rustfin/releases`, through a proxy if `HTTPS_PROXY` is set. Of the answer the server keeps only version numbers, dates, and which releases are for security or for testing.

To switch it off, set `updates.check` to `false` and restart. Then no request is made, and nothing warns you about a security update.

### Who else the server talks to

Nobody, unless you set a key for TMDb or `https.name`, or use `rustfin outside-access check`. Then, the first of these with a key for TMDb, and the next three only with a token for your DNS host:

| Who | When | What they see |
|---|---|---|
| TMDb (`api.themoviedb.org`, `image.tmdb.org`) | When you save the key, when there are new films or episodes, and once in 5 months for each film, series and season. Every week for those it didn't find, and for seasons as long as an episode has no name or description there | Your internet address, your key, the names and years of your films and series, and which seasons you have. The people who watch never ask TMDb: they get everything from your server |
| Your DNS host | At every start, every hour, when the address at home changes, for each new certificate, when you save a token, and again soon after something went wrong | The token, the server's name and its address at home. Anyone who knows the name can look that address up |
| Let's Encrypt | When a certificate is due, and every 6 hours to ask whether it is | Your internet address and `*.` with your domain, not the server's name. Every certificate is on a public list, with your domain |
| Cloudflare's public DNS (`1.1.1.1`) | For up to 2 minutes for each new certificate | A look for `_acme-challenge.` with your domain |
| Cloudflare (`https://1.1.1.1/cdn-cgi/trace`) | Every 5 minutes while `https.outside_access` is `on` or `by_hand`. Also each time a device that may be outside opens the link of an outside check over IPv4, even without `https.name` | Your internet address, which is what the server asks for |

With outside access the DNS host gets your public address too, and anyone who knows the server's name can look it up. While it is `on`, the server also asks your own router.

Requests to TMDb, the DNS host and Cloudflare's public DNS go through a proxy if `HTTPS_PROXY` is set. Those to Let's Encrypt and for your internet address don't.

## License

The server and the web app, including the Chromecast receiver, are licensed under the GNU Affero General Public License v3.0 only ([LICENSE](LICENSE)).

The app connection description ([api/LICENSE](api/LICENSE)) and the toolkit for building apps ([toolkit/LICENSE](toolkit/LICENSE)) are MIT licensed. These parts will be too, each with its own LICENSE file in its folder when it is added:

- the starter app template
- the sample plugin and the sample theme

Rustfin's documentation is licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Code and command examples in the documentation are licensed under the MIT license, so you can copy them into your own projects ([decision 0004](docs/decisions/0004-docs-license.md)).

Rustfin converts video with [FFmpeg](https://ffmpeg.org), which is a program of its own. The Docker image has a build of it under the GNU General Public License v3.0, unchanged. Its license, and where its source is, are in `/usr/share/doc/ffmpeg` in the image.

Rustfin is not affiliated with the Jellyfin project.
