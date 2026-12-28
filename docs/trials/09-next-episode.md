# Trial 9: the next episode on an iPhone in full screen

**Question:** can a page go on to the next episode while the iPhone's own player has the whole screen, with sound and without a tap?

**Status:** yes (2026-12-28), in the iPhone 18 Pro simulator with iOS 27.2 and Safari. Still to be seen on a real iPhone, with the preview of [#56](https://github.com/rustfin/rustfin/issues/56).

## What was tried

A page with one `<video playsinline>` and three HLS clips of 6 seconds: a test pattern with a silent sound track, not muted, because Safari lets a muted film start by itself anyway. One tap starts the first clip in full screen. After each `ended` the page waits 10 seconds, makes a request, and then gives the **same** element the next address, as `player.ts` does: remove `src`, `load()`, the new `src`, `play()`.

## Result

| | |
|---|---|
| At `ended` | The player keeps the whole screen, and the page's timer goes on |
| `play()` 10 seconds later, after a request | Allowed, with sound |
| Full screen | Never left, also for the third clip |

The web app itself does the same (2026-12-28, same simulator): four episodes in a row in full screen, one of them converted. After the fourth it leaves full screen and asks whether someone is still there. It gives the element the new address without removing the old one first, which works too.

## What follows

- The player's screen keeps its `<video>` for as long as someone goes on from one episode to the next. The permission to play came with their tap and belongs to that element.
- The page can't show anything over the iPhone's own player. So the countdown isn't seen there, and to ask whether someone is still there the page has to leave full screen first.

**Fallback, if a real iPhone refuses:** the button "Start now" stays on the page. `play()` says when it was refused.
