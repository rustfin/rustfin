# 0002: Movie-info and subtitle providers (TMDb, fanart.tv, OpenSubtitles)

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

Rustfin is free, open source and self-hosted. Any key we ship would be shared by every install and readable in public source, and anyone could run Rustfin inside a paid product. This record says how Rustfin uses each provider. Stage 2 builds it.

## Decision

| Provider | Key | Caching | Credit |
|---|---|---|---|
| TMDb | Each owner brings their own key, entered in a setup step. Rustfin ships no TMDb key. | Keep data and images for at most 6 months, then refresh or delete. | The TMDb notice, shown prominently (the first-run screen and the About/credits page), with the TMDb logo less prominent than Rustfin's. |
| fanart.tv | A shipped project key, plus an optional personal key setting that takes priority. To confirm before stage 2 ships a key: the project-key terms. | No rule found. Cache locally and refresh on a schedule. | No rule found. Courtesy line: "Artwork from fanart.tv". |
| OpenSubtitles | One app key shipped with Rustfin (their rules require it). Each owner signs in with their own OpenSubtitles account to download. | Keep each subtitle file next to its video. Never keep download links. | "Subtitles provided by OpenSubtitles.com", linked, where subtitles are searched or picked. |

TMDb notice text: "This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB." Use an approved logo, unchanged.

OpenSubtitles rules for the build:
- Send a `User-Agent` of the form `Rustfin vX.Y` on every request. Without it the API answers 403.
- Never ship our own OpenSubtitles username or password.
- Limits: 5 requests a second per IP (so each install has its own allowance), `/login` 1 a second, `/features` 40 per 10 seconds. Downloads: 5 a day per IP without sign-in, 20 a day for a signed-in free account, up to 1,000 for their VIP members. Counts reset at midnight UTC. Search is unlimited.
- A downloaded subtitle stays on the owner's own server, next to its video, where the server's accounts can play it. Rustfin never sends it anywhere else, never fetches subtitles nobody asked for and never ships subtitles in the app. The integrator terms allow keeping a subtitle "for the user who asked for it, on their device or their own server, for example next to the video file" and forbid keeping "a copy on your servers and serve it to your other users". They don't say whether other accounts on the same home server count as other users. To confirm with OpenSubtitles before stage 2 ships, alongside the fanart.tv check.

## Why

- TMDb's license is "non-exclusive, non-transferable, non-sublicensable" and bars selling or sublicensing access to its API. A key given to every install can be read as sublicensing. TMDb can also end a license "at any time for any reason". A key per owner keeps each owner's use under their own agreement.
- TMDb's notice must appear "prominently in or on" the app. An About page alone is not enough, so it also goes on the first-run screen.
- TMDb's cache rule says "any information", so we treat it as covering images.
- fanart.tv asks for exactly this design: a project key "required in most cases", and "we strongly recommend that projects allow users to optionally enter their personal API key". The page with project-key terms sits behind a Cloudflare check, so we could not read it. Someone signed in must read it before a key ships.
- OpenSubtitles bans apps that make users create their own key: "Using one key per application is mandatory." Their integrator terms add: "never ship your own username and password in it."

## Commercial use

- TMDb: free for non-commercial use. Selling an app that uses TMDb, or charging for one that does, needs a written agreement with TMDb (sales@themoviedb.org). Because each owner brings their own key, anyone selling a product built on Rustfin makes that agreement themselves. Training AI on TMDb data is barred.
- fanart.tv: no statement found in the pages we could read. Part of the stage 2 check.
- OpenSubtitles: "Each user's own use is free. Shared or bulk use is paid." This holds whether the app is free, paid or shows ads. Downloads for people without their own account through one shared key need a paid plan (from 20 USD a month).

## Consequences

- First run asks the owner for a TMDb key and shows how to get one. Without a key, Rustfin still works from file names and local files.
- Settings have fields for a TMDb key, a fanart.tv personal key and an OpenSubtitles sign-in.
- Before stage 2 ships: register the fanart.tv project key after reading its terms, register the OpenSubtitles app key and User-Agent, and ask OpenSubtitles whether other accounts on the same home server may play a downloaded subtitle. If not, subtitles from OpenSubtitles are shown only to the account that downloaded them.
- A credits page lists all three providers.

## Sources

- TMDb API terms: https://www.themoviedb.org/api-terms-of-use
- TMDb FAQ and request limits: https://developer.themoviedb.org/docs/faq, https://developer.themoviedb.org/docs/rate-limiting
- TMDb logos: https://www.themoviedb.org/about/logos-attribution
- fanart.tv API docs: https://api.fanart.tv/
- fanart.tv personal keys: https://wiki.fanart.tv/General/personal%20api/
- fanart.tv site terms: https://fanart.tv/terms-and-conditions/
- OpenSubtitles API docs (getting started, prices, terms for integrators, best practices, download): https://opensubtitles.stoplight.io/docs/opensubtitles-api/e3750fd63a100-getting-started

All read 2026-12-16 and checked a second time on 2026-12-17.
