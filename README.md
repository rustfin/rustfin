# Rustfin

**Press play on your own terms.**

A Jellyfin alternative, written in Rust.

[![CI](https://github.com/rustfin/rustfin/actions/workflows/ci.yml/badge.svg)](https://github.com/rustfin/rustfin/actions/workflows/ci.yml)

Rustfin will be a media server you run at home for your own movies and shows. The first app is a web app for your browser and phone. Rustfin will have its own documented app connection, so anyone can build an app for it. Plugins will run sealed off from the rest of the server. A move-over tool will help you switch from Jellyfin. Rustfin will not work with Jellyfin's apps.

## Status

Early groundwork. The server starts, but it has no accounts, library or player yet, so there is nothing to use.

- The plan, stage by stage: [plan diagrams](docs/plan/rustfin-plan-diagrams.html). GitHub shows that file as code, so [view it as a page here](https://html-preview.github.io/?url=https://github.com/rustfin/rustfin/blob/main/docs/plan/rustfin-plan-diagrams.html).
- What we're working on now: the [public board](https://github.com/orgs/rustfin/projects/1).
- Decisions so far: [docs/decisions](docs/decisions/).

## How to help now

- Bug reports and ideas are welcome. [Open an issue](https://github.com/rustfin/rustfin/issues/new/choose).
- Code contributions are not open yet. See [CONTRIBUTING.md](CONTRIBUTING.md).
- Found a security problem? Report it privately, as [SECURITY.md](SECURITY.md) explains.

## Run it

For developers only: it can't play anything yet. You need [Rust](https://rustup.rs) and a C compiler, on Linux.

```bash
cargo run                              # start the server on port 8420
curl http://localhost:8420/health      # {"status":"ok"}
cargo run -- health                    # the same check as a command: exit code 0 or 1
```

Settings are optional. They go in `rustfin.toml` in the config folder, or in the file named with `--config` or `RUSTFIN_CONFIG`. A variable overrides the file: `RUSTFIN_` and the setting's name, with two underscores for the dot, such as `RUSTFIN_HTTP__PORT=9000`.

| Setting | Default | What it is |
|---|---|---|
| `http.address` | `::` | Address to listen on. `::` is every address, IPv6 and IPv4 (only IPv4 on a machine without IPv6). `0.0.0.0` is every IPv4 address |
| `http.port` | `8420` | Port to listen on |
| `folders.config` | `~/.config/rustfin` | Database and settings. Must be on a local disk |
| `folders.cache` | `~/.cache/rustfin` | Files that can be made again |
| `folders.transcode` | `~/.cache/rustfin/transcode` | Converted video, for a short time |
| `folders.backups` | `backups` in the config folder | Backups |
| `log.format` | `text` | `text` or `json` |
| `log.level` | `info` | `error`, `warn`, `info`, `debug` or `trace`, for Rustfin's own lines. Other libraries stay at `warn`, because below it some write private data |
| `ffmpeg_path` | none | FFmpeg program (also `FFMPEG_PATH`). Not used yet |

Folders are full paths. The defaults follow `XDG_CONFIG_HOME` and `XDG_CACHE_HOME`.

## License

The server and the web app, including the Chromecast receiver, are licensed under the GNU Affero General Public License v3.0 only ([LICENSE](LICENSE)).

These parts will be MIT licensed, each with its own LICENSE file in its folder when it is added:

- the toolkit for building apps
- the app connection description
- the starter app template
- the sample plugin and the sample theme

Rustfin's documentation is licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Code and command examples in the documentation are licensed under the MIT license, so you can copy them into your own projects ([decision 0004](docs/decisions/0004-docs-license.md)).

Rustfin is not affiliated with the Jellyfin project.
