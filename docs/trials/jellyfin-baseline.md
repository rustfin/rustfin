# Jellyfin baseline numbers

Measured to give Rustfin's target numbers something to compare against: memory, scan speed and how fast a library page answers with many people browsing at once. Taken on 2026-12-16 with Jellyfin 12.4 (the current release) in its official Docker image, on the same throwaway setup as [trial 6](06-jellyfin-backups.md).

## Setup

- Computer: 16 CPU cores and 30 GiB of memory, with other programs running at the same time. The container had no CPU or memory limit.
- Library: 5,000 made-up movies ("Baseline Movie 0001 (1951)") and 2,000 episodes (40 made-up shows, 5 seasons of 10 episodes each). Every file is a hard link to one 2-second FFmpeg test clip (320x240 H.264 with AAC sound, about 200 KB), so each is a real video that Jellyfin has to inspect. Zero-length files were not tried. Made by [`gen-big-library.sh`](../../trials/06-jellyfin-backups/scripts/gen-big-library.sh).
- Two libraries, Movies and Shows, with internet metadata and image fetching off, and no chapter images, scrub-bar previews or file watching. So the scan time is Jellyfin finding and inspecting files, with no downloads.
- Memory is what `docker stats` reports for the container: its memory use without file cache. "Settled" means the middle of five readings taken after waiting 30 or 60 seconds.
- Library browse: the call the web app makes for the first page of the movie library, sorted by name, 100 items per page (`/Items?parentId=<library>&includeItemTypes=Movie&recursive=true&sortBy=SortName&startIndex=0&limit=100&fields=PrimaryImageAspectRatio,SortName,Path&imageTypeLimit=1&enableImageTypes=Primary,Backdrop,Thumb`), signed in. It returns about 68 KB of JSON. Each load level ran for 20 seconds with [oha](https://github.com/hatoo/oha) 1.17.0 from the same computer.
- Everything was run twice, each time from a fresh container. Script: [`baseline.ts`](../../trials/06-jellyfin-backups/scripts/baseline.ts).

## Numbers

| | Run 1 | Run 2 |
|---|---|---|
| Memory, settled 60 s after start, before setup | 241 MiB | 172 MiB |
| Memory, settled with two empty libraries | 293 MiB | 219 MiB |
| Full scan of 7,000 files | 189 s | 211 s |
| Highest memory during the scan | 573 MiB | 493 MiB |
| Memory, settled after the scan | 394 MiB | 322 MiB |
| Second scan, nothing changed | 4.1 s | 6.1 s |
| Memory, settled after the browse load | 433 MiB | 363 MiB |

After the scan the server held 5,000 movies, 2,000 episodes and 40 shows. The scan worked through about 33 to 37 files a second.

Library browse, 100 movies per page:

| Clients at once | Requests a second | Middle response time | 95% answered within | 99% answered within | Highest memory |
|---|---|---|---|---|---|
| 1 | 44 / 30 | 22 / 36 ms | 24 / 43 ms | 27 / 46 ms | 418 / 342 MiB |
| 10 | 260 / 220 | 39 / 45 ms | 48 / 59 ms | 50 / 69 ms | 419 / 341 MiB |
| 50 | 262 / 193 | 191 / 255 ms | 267 / 374 ms | 295 / 418 ms | 454 / 390 MiB |

Each cell is run 1 / run 2. Every request succeeded (status 200). Requests a second stopped growing between 10 and 50 clients: the server was full at about 200 to 260 requests a second, so more clients only waited longer.

The two runs differ by up to about 80% (with one client, 95% of requests were answered within 24 ms in one run and 43 ms in the other), so treat these as rough. Other programs were using the same computer.

## Starting points for Rustfin's targets

For the maintainer to decide; these only say where Jellyfin stands on this setup.

- Memory at rest with this library: Jellyfin settles at 320 to 400 MiB.
- Full scan with metadata off: Jellyfin needs about 3.5 minutes for 7,000 short files, and about 5 seconds to recheck an unchanged library.
- Library page: Jellyfin answers in about 20 to 45 ms for one person, 50 to 70 ms (99%) for 10 at once, and 300 to 420 ms (99%) for 50 at once.

## Not measured

- Scans with internet metadata on (they depend on outside services and rate limits).
- Long real files, music, photos, or a library on a network drive.
- Playback, conversion and several streams: these belong to later trials.
- Jellyfin 10.11 or 10.10: only the current release was measured.
