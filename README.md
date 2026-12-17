# Rustfin

**Press play on your own terms.**

A Jellyfin alternative, written in Rust.

[![CI](https://github.com/rustfin/rustfin/actions/workflows/ci.yml/badge.svg)](https://github.com/rustfin/rustfin/actions/workflows/ci.yml)

Rustfin will be a media server you run at home for your own movies and shows. The first app is a web app for your browser and phone. Rustfin will have its own documented app connection, so anyone can build an app for it. Plugins will run sealed off from the rest of the server. A move-over tool will help you switch from Jellyfin. Rustfin will not work with Jellyfin's apps.

## Status

Early groundwork. There is nothing to install yet.

- The plan, stage by stage: [plan diagrams](docs/plan/rustfin-plan-diagrams.html). GitHub shows that file as code, so [view it as a page here](https://html-preview.github.io/?url=https://github.com/rustfin/rustfin/blob/main/docs/plan/rustfin-plan-diagrams.html).
- What we're working on now: the [public board](https://github.com/orgs/rustfin/projects/1).
- Decisions so far: [docs/decisions](docs/decisions/).

## How to help now

- Bug reports and ideas are welcome. [Open an issue](https://github.com/rustfin/rustfin/issues/new/choose).
- Code contributions are not open yet. See [CONTRIBUTING.md](CONTRIBUTING.md).
- Found a security problem? Report it privately, as [SECURITY.md](SECURITY.md) explains.

## Build from source

You need [Rust](https://rustup.rs). Then run `cargo build`. For now the program only prints its name and version.

## License

The server and the web app, including the Chromecast receiver, are licensed under the GNU Affero General Public License v3.0 only ([LICENSE](LICENSE)).

These parts will be MIT licensed, each with its own LICENSE file in its folder when it is added:

- the toolkit for building apps
- the app connection description
- the starter app template
- the sample plugin and the sample theme

Rustfin's documentation is licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Code and command examples in the documentation are licensed under the MIT license, so you can copy them into your own projects ([decision 0004](docs/decisions/0004-docs-license.md)).

Rustfin is not affiliated with the Jellyfin project.
