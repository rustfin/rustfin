# 0005: Web framework

- Status: decided
- Date: 2026-12-17
- Spec: #1

## Context

The web app is TypeScript built with Bun and served as plain files by the Rust server, with no server rendering. It needs a TV layout moved with arrow keys, a touch-first phone layout, screens that can be swapped out, translations for all text, and speed on mid-range phones. AI coding agents will write most of it, and it has to last.

## Decision

- **Svelte 5** on **SvelteKit** with `adapter-static` in single-page-app mode: routing in the browser, one fallback `index.html`.
- **Vite**, run by Bun, as the build tool.
- **`@noriginmedia/norigin-spatial-navigation-core`** for TV focus movement, with a thin Svelte wrapper of our own. Test it on a real TV browser early, before screens are built on it.
- **Paraglide JS** for translations.

Runner-up: **Preact 11 with TanStack Router**. It is smaller and can use Norigin's React hooks, but leaves more to put together ourselves.

## Why

- Svelte 5 is small and fast, and it comes with an official router, code splitting and an official translation add-on, with no extra libraries.
- Immich runs its large, video-playing, self-hosted web app on the same stack: Svelte 5, SvelteKit with `adapter-static`, Vite and hls.js.
- The video player library costs far more than any framework difference (hls.js alone is 180.5 KB gzipped), so the choice weighs structure, tests and how well agents write the framework above the last few KB.
- Vite under Bun works: the Svelte hello app built in 0.4 s. Bun's own bundler with `bun-plugin-svelte` built it at about double the size, and that plugin has had no release since March 2025.

Hello-app sizes measured on 2026-12-16 (one counter button, TypeScript, production build, Vite 8.4.4 run by Bun 1.4.4, JavaScript gzipped):

| Framework | Size |
|---|---|
| Solid 1.9.21 | 4.4 KB |
| Preact 11.3.0 | 5.8 KB |
| Lit 3.3.3 | 6.4 KB |
| Svelte 5.61.1 | 11.3 KB |
| Vue 3.5.47 | 25.0 KB |
| React 19.3.1 | 68.2 KB |

## Main risk

No ready Svelte binding for spatial navigation exists. Norigin's framework-free core only appeared in 2026 (4.2.1, 2026-11-17), so we write and keep a wrapper of about 100 lines. If it fails on a real TV browser, the fallback is BBC's `@bbc/tv-lrud-spatial`, which needs no framework. Older TV browsers may also need a build for older JavaScript.

## Consequences

- The Rust server returns `index.html` for unknown paths and sets cache headers for the built files.
- Route files stay thin. Each route looks up its screen in a registry, so swapping a screen never touches routing.
- Plugin panels are web components, so plugin authors aren't tied to Svelte.
- Rejected: React 19 (68 KB start and the slowest first paint in the benchmark), Vue 3 (25 KB start), Lit alone (no router or translation story) and Solid (2.0 became the default a month ago and its Vite plugin didn't build it yet in our test).

## Sources

- SvelteKit single-page apps: https://svelte.dev/docs/kit/single-page-apps
- SvelteKit `adapter-static`: https://svelte.dev/docs/kit/adapter-static
- Norigin Spatial Navigation: https://github.com/NoriginMedia/Norigin-Spatial-Navigation
- BBC LRUD spatial: https://github.com/bbc/lrud-spatial
- Paraglide JS: https://github.com/generaltranslation/paraglide-js
- js-framework-benchmark: https://krausest.github.io/js-framework-benchmark/
- Immich: https://github.com/immich-app/immich
