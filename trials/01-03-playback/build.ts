// Copies and bundles the browser libraries the test pages load into web/lib (not committed).
import { cp, mkdir, rm } from "node:fs/promises";

const out = "web/lib";
await rm(out, { recursive: true, force: true });
await mkdir(`${out}/fonts`, { recursive: true });

// JASSUB ships as ES modules with bare imports, so bundle the page side and the worker side.
// The pages pass every worker and wasm URL to JASSUB explicitly instead of relying on import.meta.url.
for (const [entry, name] of [
  ["node_modules/jassub/dist/jassub.js", "jassub.js"],
  ["node_modules/jassub/dist/worker/worker.js", "jassub-worker.js"],
]) {
  const r = await Bun.build({ entrypoints: [entry], format: "esm", target: "browser", minify: true });
  if (!r.success) throw new AggregateError(r.logs, `bundling ${entry} failed`);
  await Bun.write(`${out}/${name}`, r.outputs[0]);
}
await cp("node_modules/jassub/dist/wasm", `${out}/wasm`, { recursive: true });
await cp("node_modules/jassub/dist/default.woff2", `${out}/default.woff2`);
await cp("node_modules/hls.js/dist/hls.min.js", `${out}/hls.min.js`);
// The "custom font" for the styled subtitles: Pacifico, SIL Open Font License.
await cp("node_modules/@expo-google-fonts/pacifico/400Regular/Pacifico_400Regular.ttf", `${out}/fonts/Pacifico.ttf`);
console.log(`built ${out}`);
