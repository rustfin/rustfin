# Trial 6: reading Jellyfin backups

A prototype reader for Rustfin's move-over tool, and the scripts that build the throwaway Jellyfin servers it was tested on. Results are in [`docs/trials/06-jellyfin-backups.md`](../../docs/trials/06-jellyfin-backups.md) and [`docs/trials/jellyfin-baseline.md`](../../docs/trials/jellyfin-baseline.md).

Clean-room: this was built from Jellyfin's public docs and API reference, a running Jellyfin used through its API, and the data files it writes. No Jellyfin source code was read.

## The reader

`reader/` is a small Rust program. Give it a backup archive made by Jellyfin 10.11 or later, or a copy of a stopped Jellyfin's data folder (10.10 or later) in the Docker image's layout:

```sh
cargo run --release -- path/to/jellyfin-backup-20261217054348.zip
cargo run --release -- path/to/stopped-data-folder
cargo run --release -- path/to/backup.zip --check-password some-user some-password
```

It prints the libraries, every user with their access rules and what would happen to them in stage 5, every media file with its path, size and length, each user's activity counts, playlists, collections and intro and credit markers. It never writes to the backup or the data folder: SQLite files are copied to a temporary folder before they are opened.

Archives are checked before anything is read: at most 200,000 entries, 2 GiB per entry and 64 GiB in total, no paths that leave the archive, no links, and no entry that holds more bytes than it declares.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

## Rebuilding the throwaway Jellyfin

Needs Docker, FFmpeg, Bun and curl with jq. Everything is made up: test-pattern videos, made-up titles and users. Pick any empty work folder.

```sh
W=/tmp/jf-trial                         # any empty folder
scripts/gen-media.sh "$W/media"         # 11 tiny clips, 3 subtitle files, chapters
scripts/run-jellyfin.sh 10.11.11 18611 "$W"
bun scripts/seed.ts http://127.0.0.1:18611        # setup, libraries, users, activity
docker stop rustfin-trial-jf-10.11.11
bun scripts/add-segments.ts "$W/jf-10.11.11/config/data/jellyfin.db" eedbde396212d1faf7d1e0eaccdd9159
docker start rustfin-trial-jf-10.11.11
scripts/make-backups.sh http://127.0.0.1:18611    # one full backup, one database-only backup
bun scripts/probe-kinds.ts http://127.0.0.1:18611 "$W/jf-10.11.11/config/data/jellyfin.db"
```

The containers listen on 127.0.0.1 only. Backups land in `$W/jf-<version>/config/data/backups/`. For a 10.10 data-folder copy, run 10.10.7 the same way (it has no backup feature), stop it, and copy `$W/jf-10.10.7/config`.

The item id above is "Test Movie Four"; Jellyfin derives ids from file paths, so it is the same on every run that uses `/media` as the mount point. The trial also installed the "Chapter Segments Provider" plugin from Jellyfin's plugin catalog and ran the "Media Segment Scan" task, so one set of markers comes from a real provider.

For the baseline numbers:

```sh
scripts/gen-big-library.sh "$W/big"     # 5,000 movies, 2,000 episodes, hard links to one clip
JF_NAME=rustfin-trial-jf-baseline scripts/run-jellyfin.sh 12.4 18620 "$W/baseline" "$W/big"
bun scripts/baseline.ts http://127.0.0.1:18620 rustfin-trial-jf-baseline
```

`baseline.ts` needs [oha](https://github.com/hatoo/oha) (`cargo install oha`). Set `DOCKER="sudo docker"` if your Docker needs it. Remove the containers with `docker rm -f` when done.

## License

AGPL-3.0-only, like the rest of this repository ([LICENSE](../../LICENSE)).
