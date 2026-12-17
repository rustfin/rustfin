# Rustfin design brief

_The scope and the look, decided once in stage 0. Short on purpose. The web app (stages 4a and 4b) and the website build from this._

## What

Rustfin is a free, open-source media server people run at home for the films and shows they already own. Its first app is a web app for the browser, the phone (installed to the home screen) and the TV's browser. The project also has a public website.

**Tagline:** Press play on your own terms.
**Description line:** A Jellyfin alternative, written in Rust.

## Why it exists

People who self-host their media want it to just play, on every screen in the house, without a company in the middle. They want to see why a video is converting, find films even when the files are badly named, and shape the home screen for their household. Rustfin should feel like their own private cinema, not a dashboard.

## Primary users

- **Household viewers** (any age, not technical): pick a profile, find something, press play. On a phone, a computer or a TV with a remote.
- **The owner** who runs the server: invites people, fixes matches, designs the home rows, reads why a stream converts. Comfortable with settings, not necessarily a developer.
- **App builders and themers**: use the published toolkit and theme settings to make it their own.

## The look: **Projector**

Picked by the maintainer on 2026-12-17 from three mockups (Projector, Oxide, Remix). The reference is the mockup in [`docs/design/projector/`](docs/design/projector/index.html).

- A dark room with a wall of posters. On the website the pointer is a projector beam that warms and lights the posters it passes, with film grain and a slight flicker.
- Headlines set like a cinema title card: **Big Shoulders Display** (700, 900), upper case. Body text **Spline Sans** (400, 600); small labels **Spline Sans Mono** (500).
- Colors: background `#0C0B0A`, raised `#15130F`, text `#F1EADF`, quiet text `#A59C8E`, tungsten accent `#FFC977` (text on it `#1A1206`), lines `#2A2620`.
- **The website is bold; the app is calm.** The beam, grain and flicker belong to the website. The app keeps the same dark room, type and tungsten accent, with big touch targets on phones and a clear lit focus frame on the TV, so it is always obvious where you are.
- Posters are the art. On the website and in demos, only openly licensed or public-domain posters, credited (no studio posters still under copyright, no AI-made posters, no characters with live trademarks).

## Scope for the beta (stages 4a and 4b)

- Sign-in and the "Who's watching?" picker with PINs; user settings.
- Home from the owner's rows, and the owner's home-screen editor.
- Browse (filters, sorting, folder view), search, detail and person pages, collections, favorites, playlists.
- The player: subtitles, audio and quality choice, Skip Intro, next episode, clips before the movie, picture-in-picture, keyboard shortcuts, and the "why converting" panel.
- The admin dashboard: users, profiles, invites, jobs, logs, activity, security warnings, backup and restore, the lists for Unmatched, "Needs a look" and "Hidden from limited profiles".
- Phone layout installable to the home screen, and a TV layout driven by arrow keys.
- The public website: home page (the Projector hero), why Rustfin, the app, docs and download.

## States every screen covers

Loading, empty (a new server with no libraries; a profile with nothing watched), error (server unreachable, a file that can't play, a lost video pass), signed out, a kids' profile with limits, an admin view, offline phone, slow connection, very long titles and names, right-to-left-ready text (English only in the beta), and reduced motion.

## Out of scope

Native apps, music, books, photos, live TV, watching together, plugin panels in the web app, and a public plugin catalog. These come after the beta. No marketing animation inside the app.

## Non-negotiables

- **Accessibility:** WCAG 2.2 AA contrast and focus, every action works with a keyboard and a TV remote, screen-reader labels, and `prefers-reduced-motion` turns the website effects into a still picture.
- **Speed** (from decision 0007): the home screen shows within 2.5 s on Chrome slowed to a mid-range phone on slow 4G; at most 150 KB of JavaScript (gzipped) before the player; interactions answer within 200 ms; browse screens scroll at 60 frames a second.
- **Page weight:** the website home page stays under 800 KB with its posters, fonts included.
- **Replaceable parts:** every screen can be replaced, all text goes through the translation layer, and all colors and type come from theme settings, so a theme can change the whole look.
- **Plain words** in the interface, no long dashes, and no names of real people in sample data.

## Success

A household member picks a profile on the TV and is watching something within three button presses, and an owner who switched from Jellyfin says it feels like their own cinema.
