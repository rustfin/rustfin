# Trial 6: Jellyfin backups

Result: passed. Everything stage 5 plans to bring over can be read from a Jellyfin 10.11 or 12.4 backup and from a stopped 10.10 data-folder copy. Three things need care: custom images are missing when the backup's Metadata box is unticked, the 10.10 layout needs its own reader, and several common access rules have no Rustfin counterpart yet (see "Access rules").

Stage 5 of the plan is the move-over tool: point it at a Jellyfin backup, read a dry-run report, confirm. This trial made backups from throwaway Jellyfin servers with made-up users and test-pattern videos, worked out where each thing lives, and wrote a reader that lists all of it.

Clean-room: only Jellyfin's [backup docs](https://jellyfin.org/docs/general/administration/backup-and-restore), its API reference (each server serves it at `/api-docs/openapi.json`), the running servers used through their API, and the files they wrote were used. No Jellyfin source code was read.

## What was built

In [`trials/06-jellyfin-backups/`](../../trials/06-jellyfin-backups/), its own Cargo workspace:

- `scripts/gen-media.sh`: 11 tiny FFmpeg test clips and 3 `.srt` subtitle files (`testsrc2` and sine tones) named like made-up movies ("Test Movie One (2001)") and a made-up show. Some have two audio tracks, one has an embedded subtitle track, two have `.srt` files beside them, one has chapters named Intro, Main and Credits.
- `scripts/run-jellyfin.sh`: a throwaway Jellyfin in Docker, bound to 127.0.0.1, with fresh folders.
- `scripts/seed.ts` (Bun): finishes setup, adds three libraries with internet metadata off, scans, adds eight made-up users with different access rules and makes activity (watched, resume points, play counts, favorites, a like, a playlist, a collection, an edited title and overview with both fields locked, a whole-item lock, ratings, a tag, an uploaded poster and a profile picture).
- `scripts/add-segments.ts`: writes made-up intro and credits markers into a stopped server's database, standing in for a marker plugin. The "Chapter Segments Provider" plugin from Jellyfin's catalog was also installed to get markers from a real provider.
- `scripts/make-backups.sh`: one backup with every box ticked and one with only the database.
- `scripts/probe-kinds.ts`: works out how access rules are stored (below).
- `reader/`: the prototype reader in Rust. It opens an archive with size and path limits, or a data folder through copies of its SQLite files, and prints users with their access rules and stage 5 outcome, every media file with path, size and length, activity counts, playlists, collections and markers. `--check-password` checks a password against the stored hash.

Versions tested: 10.10.7 (data-folder copy only, it has no backup feature), 10.11.11 (newest 10.11) and 12.4 (the current release, tagged `latest` on Docker Hub as of 2026-12-16). The plan names 10.11 as the first version with Jellyfin's own backup; its docs agree.

## Results

| Item stage 5 needs | 10.11.11 backup | 12.4 backup | 10.10.7 folder copy |
|---|---|---|---|
| Users and admin flag | Pass | Pass | Pass |
| Access rules | Pass | Pass | Pass |
| Password hash, empty password told apart | Pass | Pass | Pass |
| Watched marks, resume points, play counts, favorites, likes | Pass | Pass | Pass (likes stored as a rating of 10) |
| Playlists (owner and members) | Pass | Pass | Pass |
| Collections | Pass | Pass | Pass |
| Manual edits and locked fields | Pass | Pass | Pass |
| Custom images | Pass with Metadata ticked; missing without | Same | Pass |
| User profile pictures | Pass, always included | Pass | Pass |
| Intro and credit markers | Pass | Pass | Pass (written by our script; the 10.10 plugin wrote none) |
| File path, size and length per item | Pass | Pass | Pass |
| Library folders | Pass | Pass | Pass |

The reader's output on the 12.4 backup, shortened:

```text
Source: backup archive, engine 0.2.0
Jellyfin version: 12.4.0.0
Backup options: Database=true Metadata=true Subtitles=true Trickplay=true
  trial-kid (user)
    password: PBKDF2-SHA512, 210000 rounds, 16-byte salt, 64-byte hash; stage 5 case a (signs in with the old password)
    arrives: switched off (rules that cannot be copied)
    access: only Kids; rating cap: 10
    cannot copy exactly: home network only (EnableRemoteAccess); downloads turned off (EnableContentDownloading); unrated items blocked (BlockUnratedItems: Movie, Series)
  /media/movies/Test Movie Four (2004)/Test Movie Four (2004).mkv 517588 5.02  [whole item locked; rated PG; chapters Intro/Main/Credits; 4 markers]
  /media/movies/Test Movie One (2001)/Test Movie One (2001).mkv 198565 2.02  [locked: Name+Overview; rated PG-13]
  /media/movies/Test Movie Two (2002)/Test Movie Two (2002).mkv 330426 3.02  [Primary image in backup]
Activity per user (watched / resume points / favorites / total plays / liked / last played):
  trial-regular: 4 / 2 / 2 / 6 / 1 / 2026-12-17T07:54:18.6455146Z
```

The counts match what `seed.ts` did. The 10.11 backup gives the same output. The 10.10 copy has one more watched movie, because a later check marked it watched there (below). The database-only backups differ from the full ones in one line: `Primary image MISSING`.

## The backup archive (10.11 and 12.4)

A zip file named `jellyfin-backup-<yyyyMMddHHmmss>.zip` in the server's `data/backups` folder. The name has one-second resolution: two backups started in the same second overwrite each other (seen while making these).

| Path in the zip | What it holds |
|---|---|
| `manifest.json` | `ServerVersion` (for example `12.4.0.0`), `BackupEngineVersion` (`0.2.0` on both versions), `DateCreated`, and `Options` (which boxes were ticked). Its `DatabaseTables` list only says "DbSet`1" and is no use. |
| `Database/<Table>.json` | One JSON array per database table, column names as keys, ids in lower case with dashes, true/false for flags. 30 tables on 10.11, 31 on 12.4 (adds `LinkedChildren`). Always included. |
| `Config/` | `system.xml`, `network.xml`, `encoding.xml`, `database.xml`, and `users/<name>/` with profile pictures. |
| `Root/default/<Library>/` | One folder per library: `*.mblink` files hold the media folder paths, an empty `<type>.collection` file names the type (`movies`, `tvshows`, `boxsets`), `options.xml` holds library settings. |
| `Data/playlists/<name>/playlist.xml`, `Data/collections/<name> [boxset]/collection.xml` | Playlists and collections, members listed by media file path. |
| `Data/metadata/library/<xx>/<id>/` | Images Jellyfin stores itself, uploaded ones included. Only with Metadata ticked. |
| `Data/subtitles/<xx>/<id>/<n>.srt` | Subtitles Jellyfin pulled out of media files or downloaded. Only with Subtitles ticked. 12.4 adds a `.srt.meta` beside each. |
| `Data/ScheduledTasks/` | Task history. |

Not in the archive: installed plugins and their settings, logs, the cache, and the media itself.

Sizes for this small library: 62 KB (10.11) and 61 KB (12.4) with everything ticked, 34 KB with only the database.

**The archive is a secret.** `Users.json` holds password hashes, `Devices.json` holds every signed-in device's access token, and `ActivityLogs.json` holds the IP addresses of sign-ins. Stage 5 should read it in temporary storage, keep nothing from those tables beyond what it imports, and delete the unpacked copy when done.

## The data-folder copy (10.10, and 10.11 or later)

With the official Docker image this is the `/config` folder. The 10.10 layout has two SQLite databases:

- `data/jellyfin.db`: `Users`, `Permissions`, `Preferences`, `AccessSchedules`, `ImageInfos` (profile pictures), `MediaSegments` (markers).
- `data/library.db`: `TypedBaseItems` (every item), `UserDatas` (watch history), `Chapters2`, `mediastreams`, `ItemValues`.

From 10.11 everything is in `data/jellyfin.db`, with the same tables and column names as the archive's JSON files. The reader handles a 10.11 folder copy through the same code as the archive, and its output matched the 10.11 backup's exactly.

Things to know about folder copies:

- `library.db-wal` was 4 MB after a clean stop, so the newest data can sit in the `-wal` file. Copy the database with its `-wal` and `-shm` files and open the copy, never the original.
- 10.10 stores item ids as 16-byte blobs in .NET's byte order (the first three groups reversed). `3d3c14c5 be5a f4c4 ...` is item `c5143c3d-5abe-c4f4-...`.
- A folder copy doesn't record the Jellyfin version as plain text. The newest row in `__EFMigrationsHistory` tells versions apart (`20240928082930_...` on 10.10.7, `20260524120336_...` on 10.11.11, `20261002210711_...` on 12.4), and `library.db` exists only up to 10.10.

## Where each item lives

| Item | 10.11 and later (archive JSON or `jellyfin.db`) | 10.10 folder |
|---|---|---|
| Users | `Users`: `Id`, `Username`, `Password`, `AuthenticationProviderId` | same, in `jellyfin.db` |
| Admin, switched off, most permissions | `Permissions`: one row per user per setting, `Kind` number and true/false `Value` | same |
| Library access, tags, unrated blocks, devices | `Preferences`: `Kind` number and a comma-separated `Value` | same |
| Rating cap | `Users.MaxParentalRatingScore` and `MaxParentalRatingSubScore` | `Users.MaxParentalAgeRating` |
| Access times | `AccessSchedules`: day, start hour, end hour. Day 7 is "every day" (checked); the rest follow the API reference's `DynamicDayOfWeek` order (0 Sunday to 6 Saturday, 8 weekdays, 9 weekends) | same |
| Watched, resume point, play count, favorite, like, last played | `UserData`, one row per user, item and key. Episodes have two rows (the item id and a series key) | `library.db` `UserDatas`, keyed by a history key and the user's number (`Users.InternalId`) |
| Playlists | `playlist.xml` (owner, members by path, shares); 12.4 also `LinkedChildren` by id | `playlist.xml` |
| Collections | `collection.xml` (members by path); 12.4 also `LinkedChildren` | `collection.xml` |
| Manual edits | the edited values in `BaseItems` (`Name`, `Overview`, `OfficialRating`, `Tags`) | `TypedBaseItems` |
| Locked fields | `BaseItemMetadataFields`: a number per locked field (Name is 5, Overview is 6: the order of `MetadataField` in the API reference) | `TypedBaseItems.LockedFields`, text like `Name\|Overview` |
| Whole-item lock | `BaseItems.IsLocked` | `TypedBaseItems.IsLocked` |
| Item images | `BaseItemImageInfos`: item, `ImageType` (0 is Primary: the API reference's `ImageType` order), stored path | `TypedBaseItems.Images`, text like `%MetadataPath%/library/50/<id>/poster.png*<ticks>*Primary*200*300*<blurhash>` |
| Profile pictures | `ImageInfos` and `Config/users/<name>/` | same |
| Intro and credit markers | `MediaSegments`: item, `Type` (5 Intro, 4 Outro, the `MediaSegmentType` order, checked through the API), start and end in ticks, provider id | `jellyfin.db` `MediaSegments` |
| Chapters | `Chapters` (names such as Intro and Credits are kept) | `Chapters2` |
| File path, size, length | `BaseItems.Path`, `Size` (bytes), `RunTimeTicks` (100 ns units) | `TypedBaseItems` |
| Library folders | `Root/default/<Library>/*.mblink` | `root/default/...` |

Item ids come from file paths: the same file got the same id on all three versions.

### Version-specific details

- 10.10 writes watch history under every key an item has: its id, its first "history key" (`UserDataKey`, which becomes the TMDb number once metadata is fetched) and each provider id (an IMDb `tt` id too). Only the first key is in `UserDataKey`, so stage 5 must also map the `ProviderIds` values. Checked by giving a test item made-up TMDb and IMDb ids and marking it watched: three rows appeared. A provider value can name more than one item (TMDb numbers movies and shows separately, and the same film can sit in two libraries), so the reader gives a row to an item only when its key names exactly one, and counts the rest; stage 5 should list those in the dry run. Not seen in the trial, which had metadata fetching off.
- 10.10 has no `Likes` column; a like was stored as `Rating` 10.0.
- 10.11 and later keep history for items that disappeared under a `PLACEHOLDER` item ("detached from its original item"). Stage 5 should count these in the dry run and leave them out.
- The rating cap column changed from `MaxParentalAgeRating` (10.10) to a score and sub-score (10.11). The numbers are Jellyfin's own scale: `/Localization/ParentalRatings` gives PG 10, PG-13 13, TV-14 14, and sub-scores such as TV-PG-D (score 10, sub-score 1).
- The `Permissions` and `Preferences` kind numbers were the same on all three versions.
- `IsHidden` is true for every new user, so it says nothing.

## Passwords

Format: `$PBKDF2-SHA512$iterations=210000$<salt>$<hash>`, with the salt (16 bytes) and the hash (64 bytes) in upper-case hex. It is PBKDF2 with HMAC-SHA512 over the password's UTF-8 bytes. Checked by recomputing a known password's hash, in Python while exploring and in the reader's tests with the [`pbkdf2`](https://crates.io/crates/pbkdf2) crate; a wrong password and an empty one don't match. Same format on 10.10.7, 10.11.11 and 12.4.

An empty password is stored as no password at all (null). That is true for a user created with an empty password, a password reset from the dashboard, and a user who changed their password to empty. All of them can sign in with an empty password. Watch out: the API still reported `HasPassword: true` for the last two, so stage 5 must trust the data, not the API.

A user signing in through a plugin (LDAP and similar) has a different `AuthenticationProviderId`. The reader puts them in case (c), switched off with a reset link. LDAP itself was not tried.

Older servers may have older hash formats; any format other than PBKDF2-SHA512 is reported as unknown and falls into case (c).

## Access rules

The numbers Jellyfin stores for each policy setting are not in the API reference. `probe-kinds.ts` changed one setting at a time through the API on a throwaway user and recorded which row changed. The result, identical on 10.10.7, 10.11.11 and 12.4:

- `Permissions` kinds: 0 IsAdministrator, 1 IsHidden, 2 IsDisabled, 3 EnableSharedDeviceControl, 4 EnableRemoteAccess, 5 EnableLiveTvManagement, 6 EnableLiveTvAccess, 7 EnableMediaPlayback, 8 EnableAudioPlaybackTranscoding, 9 EnableVideoPlaybackTranscoding, 10 EnableContentDeletion, 11 EnableContentDownloading, 12 EnableSyncTranscoding, 13 EnableMediaConversion, 14 EnableAllDevices, 15 EnableAllChannels, 16 EnableAllFolders, 17 EnablePublicSharing, 18 EnableRemoteControlOfOtherUsers, 19 EnablePlaybackRemuxing, 20 ForceRemoteSourceTranscoding, 21 EnableCollectionManagement, 22 EnableSubtitleManagement, 23 EnableLyricManagement.
- `Preferences` kinds: 0 BlockedTags, 3 EnabledDevices, 4 EnabledChannels, 5 EnabledFolders (library ids), 6 EnableContentDeletionFromFolders, 10 BlockUnratedItems, 12 AllowedTags. Other kinds are display settings.
- `BlockedMediaFolders` and `BlockedChannels` are accepted by the API but not stored.
- `EnableUserPreferenceAccess` and `SyncPlayAccess` are columns in `Users`, not kind rows (checked on 12.4 by flipping them through the API). `SyncPlayAccess` is 0 create and join groups, 1 join only, 2 none.

What Rustfin can hold, assuming stage 1 builds the rules its plan names (admin, switched off, library list, age-rating cap):

| Jellyfin rule | Rustfin |
|---|---|
| Admin | Exact (arrives switched off until a new password, per the plan) |
| Switched off | Exact (arrives switched off) |
| All libraries, or a list of libraries | Exact |
| Rating cap (score) | Exact if Rustfin rates items on the same scale. Item scores are in `BaseItems.InheritedParentalRatingValue`, but Rustfin's own scan will rate items itself |
| Rating cap with a sub-score (TV-PG-D and similar) | Can't copy |
| Block unrated items (by type) | Can't copy |
| Blocked tags, allowed tags | Can't copy |
| Access times | Can't copy |
| Limited to some devices, most streams at once, outside bitrate limit | Can't copy |
| Home network only, downloads off, playback or conversion off (including `EnableMediaConversion` and `EnableSyncTranscoding`) | Can't copy |
| Can't change own settings (`EnableUserPreferenceAccess` off) | Can't copy |
| Extra rights: delete media, manage collections, subtitles or lyrics, control others' sessions, public sharing | Left out; this only narrows access |
| Live TV and channel rules, watch-together (`SyncPlayAccess`) | Not applicable: Rustfin has no live TV or watch-together, so there is nothing to protect |
| Hidden from the sign-in screen, failed-sign-in lockout | Not access rules; ignored |

A user with any "can't copy" rule arrives switched off, as the plan says. With the test users that was the kid (unrated items blocked, home network only, downloads off) and the teenager (blocked tag, access times, one stream at once). Kids' accounts in real households often use exactly these rules, so many of them would arrive switched off.

## What is missing when boxes are unticked

Unticking Metadata drops every image Jellyfin keeps itself: uploaded posters, the playlist and library collages, and downloaded artwork. The database still lists them, so the dry run can say exactly which images are missing. Profile pictures are always included. Images saved beside the media files are not in any backup, but stage 5 scans the media folders anyway.

Unticking Subtitles drops only subtitles Jellyfin pulled out of media files or downloaded. Pulled-out ones can be made again from the media. Downloaded ones are lost. `.srt` files beside the media are never in the backup and don't need to be.

Trickplay (scrub-bar previews) was turned off in this trial, so that box made no difference here. Rustfin will build its own previews.

There is no field that tells an uploaded image from a downloaded one. With metadata fetching off, only the uploaded poster and Jellyfin's generated collages existed, so stage 5 should bring over every image it can match and let a later refresh replace them.

## Intro and credit markers

Markers are in `MediaSegments`, written by plugins. Jellyfin 10.10.7, 10.11.11 and 12.4 have no API to write them, and their read API (`GET /MediaSegments/{itemId}`) hides markers from plugins that aren't installed: the script-written markers stayed hidden while the Chapter Segments Provider's showed up. The backup keeps all of them, with the provider's id. Stage 5 can bring them all over. Chapters named "Intro" and "Credits" are also in the backup, so Rustfin could make markers from them for files that have no plugin markers.

## Stage 5 must handle

1. Two input layouts: the archive (10.11+) and data folders (10.10, and 10.11+ in the same tables as the archive).
2. Refuse backup engines other than `0.2.0` until tested, and versions older than 10.10.7 with "upgrade to 10.11 and make a backup".
3. Open archives with entry-count, size and path limits, and catch entries that inflate past their declared size. The reader's tests cover these.
4. Copy SQLite files with their `-wal` and `-shm` files before opening.
5. Map 10.10 watch history through every key (`UserDataKey`, item id, provider ids) and the user number. Item ids win; a key that names more than one item goes in the dry run, not to whichever item matches last.
6. Merge the two history rows each episode has, and skip `PLACEHOLDER` history.
7. Match playlist and collection members by file path.
8. Report missing images when Metadata was unticked, with a hint to make a new backup with it ticked.
9. Verify PBKDF2-SHA512 passwords, treat null as "no password" whatever the API says.
10. Treat the archive as a secret (password hashes, access tokens, IP addresses).
11. Compare password hashes in constant time, since stage 5 checks passwords on sign-ins over the network.
12. Refuse image and profile picture paths that climb out with `..` before copying them anywhere, whatever the archive checks did.

## What the plan should change

- **Decide which kid-account rules stage 1 supports.** Blocking unrated items and home-network-only are common on kids' accounts in Jellyfin. If Rustfin can't hold them, most kids' accounts arrive switched off and need an admin's attention. Suggest adding "block unrated items" to stage 1's rating cap, since it is part of the same rule.
- **Say how Rustfin rates items.** Copying a rating cap exactly only works if Rustfin scores ratings on the same scale (PG 10, PG-13 13 and so on, by country).
- **Add the 10.10 folder layout to stage 5's input list** explicitly: it is a separate reader, not just "a copy of its data folders".
- **Make markers from chapters** as a fallback, since markers depend on plugins.
- No fallback needed: nothing stage 5 plans to bring over was unreadable.

## Not done

- LDAP and other sign-in plugins were not installed, so external sign-in was only recognised by the provider id, not tested end to end.
- Trickplay data was not made.
- Jellyfin versions before 10.10.7 and 10.11 releases other than 10.11.11 were not tried.
- The 10.10 Chapter Segments Provider plugin (version 3.0) wrote no markers in our run; the reason was not looked into.
- Restoring a backup into Jellyfin was not tried; it isn't needed for reading.
- Only the Docker image's folder layout was tried. A package install keeps its config folder elsewhere (`/etc/jellyfin`), so the reader doesn't read such a data folder. Image and profile picture paths from package installs and Windows servers (backslash paths) are matched by the reader and covered by its tests, but no backup from either was made.
- The checks after review were rerun on 12.4 only, from fresh containers. On that rerun, creating a collection with its members in the same API call left it empty, so `seed.ts` now adds the members in a second call.
