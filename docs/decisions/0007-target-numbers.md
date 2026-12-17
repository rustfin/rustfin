# 0007: Target numbers

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

Rustfin should use less memory and answer faster than Jellyfin. These targets make that checkable. Every number is measured on the same reference machine (a 16-thread x86-64 machine with 30 GiB of memory) with the method in [the Jellyfin baseline](../trials/jellyfin-baseline.md), next to Jellyfin 12.4's numbers measured the same way. Jellyfin's numbers are two runs on a busy machine, so they differ by up to 40%.

## Decision

A missed target blocks its stage until it is fixed or the target is deliberately changed (plan rule).

### Server (checked in stage 2)

| Measure | Rustfin target | Jellyfin 12.4 |
|---|---|---|
| Memory 60 s after start, idle | ≤ 60 MiB | 172 to 241 MiB |
| Highest memory during a scan of the 7,000-file test library | ≤ 200 MiB | 493 to 573 MiB |
| Memory after that scan | ≤ 120 MiB | 322 to 394 MiB |
| Full scan of the 7,000-file test library, internet info off | ≤ 60 s | 189 to 211 s |
| Rescan with nothing changed | ≤ 2 s | 4.1 to 6.1 s |
| Browse 100 items per page, 50 clients at once | ≥ 1,000 requests a second, 99% within 100 ms | about 193 to 262 requests a second, 99% within 295 to 418 ms |

### Playback (checked in stage 3)

| Measure | Rustfin target |
|---|---|
| One 1080p H.264 conversion on the CPU only | At least 1.5 times real time, using at most 4 CPU threads |
| Audio-only conversion (video copied) | At most 5% of one core. Trial 1 measured about 6% of a full conversion. |
| 4 CPU conversions of 1080p at once | No stream stalls on the reference machine |
| 10 direct-play streams at once | At most 5% total CPU |
| 6 conversions of 1080p at once on AMD graphics (VAAPI) | No stream stalls |

### Web app (checked in stage 4b)

Measured on a first visit, in Chrome throttled to a mid-tier phone with slow 4G:

| Measure | Rustfin target |
|---|---|
| Home screen shown (Largest Contentful Paint) | Within 2.5 s |
| JavaScript loaded at first, not counting the player | ≤ 150 KB gzipped |
| Response to taps and clicks (Interaction to Next Paint) | ≤ 200 ms |
| Scrolling browse screens | Holds 60 frames a second |

Stage 4b also rechecks these on the real mid-range Android phone in [0006](0006-test-hardware.md).

## Why

- The server targets are half of Jellyfin's best run or better (most are about a third), so the gap shows even with Jellyfin's 40% spread between runs.
- The page-speed targets are Google's "good" levels for Core Web Vitals (LCP 2.5 s, INP 200 ms).
- The playback targets cap CPU-only conversion at 4 threads, so the numbers say what a machine with no graphics card can serve.

## Consequences

- Each stage's checks run the baseline method on the reference machine and record the numbers in its pull request.
- The test library is the generated 7,000-file library from the baseline: test-pattern clips only.
- Changing a target needs a new decision record or an edit to this one, with the reason.

## Sources

- Jellyfin baseline method and numbers: [docs/trials/jellyfin-baseline.md](../trials/jellyfin-baseline.md)
- Core Web Vitals levels: https://web.dev/articles/vitals
- Stage 0 spec: https://github.com/rustfin/rustfin/issues/1
