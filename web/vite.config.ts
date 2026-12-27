// Builds the web app as plain files: one index.html for every address, routing in the browser.
import { paraglideVitePlugin } from "@inlang/paraglide-js";
import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import { defineConfig } from "vite";

export default defineConfig({
  // What most screens share comes in one file: many of a kilobyte take a third of a second more on a slow phone.
  // Nothing that imports SvelteKit, which comes along then, and its page for errors loads itself over and over.
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: "shared",
              test: /\/web\/src\/(paraglide|lib\/(problem|words|form|Words|Field|Form|Dialog|Moving|Notice|TryAgain|Reveal|Row)\b)/,
              minShareCount: 2,
            },
          ],
        },
      },
    },
  },
  // For `bun run dev`: the pages ask the server for everything.
  server: { proxy: { "/v1": "http://localhost:8420", "/s/": "http://localhost:8420" } },
  plugins: [
    paraglideVitePlugin({
      project: "./project.inlang",
      outdir: "./src/paraglide",
      strategy: ["baseLocale"],
      emitTsDeclarations: true,
    }),
    sveltekit({
      adapter: adapter({ fallback: "index.html", precompress: true }),
      // The default is the time, which would make every build of the same commit different.
      version: { name: process.env.GITHUB_SHA ?? "dev" },
      // Goes into index.html with the hash of the script that starts the app. The server only adds what
      // works in a header alone: both policies count, and the server doesn't know the hash.
      csp: {
        mode: "hash",
        directives: {
          "default-src": ["none"],
          "script-src": ["self"],
          // The style SvelteKit writes on the hidden element that reads out a new page's title. After an update
          // of SvelteKit the browser's console may name another hash, and the tests in e2e/ fail until it's here.
          "style-src": [
            "self",
            "unsafe-hashes",
            "sha256-S8qMpvofolR8Mpjy4kQvEm7m1q8clzU4dfDH0AmvZjo=",
          ],
          "font-src": ["self"],
          "img-src": ["self"],
          "connect-src": ["self"],
          // Films, and `blob:` for hls.js, which hands the browser a converted film piece by piece.
          "media-src": ["self", "blob:"],
          "base-uri": ["none"],
          "form-action": ["self"],
        },
      },
    }),
  ],
});
