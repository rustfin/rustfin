// Turns results/<browser>.json into results/summary.md (tables used in the trial write-up).
import { readdirSync, readFileSync, writeFileSync } from "node:fs";

const dir = `${import.meta.dir}/results`;
type Run = Record<string, any>;
const files = readdirSync(dir).filter((f) => f.endsWith(".json")).sort();
const out: string[] = [];
const yn = (v: unknown) => (v === true ? "yes" : v === false ? "no" : "?");

out.push("## Every clip by every route", "");
out.push("`*` marks the route the device test picked. CPU is the whole browser, in percent of one core, over the run.", "");
out.push("| Browser | Clip | Route | Played | Video | Audio | First frame | Dropped / shown | CPU | JS + WASM downloaded | Error |");
out.push("|---|---|---|---|---|---|---|---|---|---|---|");
for (const f of files) {
  const r = JSON.parse(readFileSync(`${dir}/${f}`, "utf8"));
  for (const x of r.runs as Run[]) {
    const kb = Math.round((x.bytes.js + x.bytes.wasm) / 1024);
    const err = x.error ? String(x.error).replace(/\|/g, "/").slice(0, 70) : "";
    out.push(
      `| ${r.browser} ${r.version} | ${x.clip.replace("clips/", "")} | ${x.route}${x.predicted ? " *" : ""} | ${yn(x.ok)} | ${yn(x.video)} | ${yn(x.audio)} | ` +
        `${x.firstFrameMs ? Math.round(x.firstFrameMs) + " ms" : "-"} | ${x.framesDropped ?? "-"} / ${x.framesShown ?? "-"} | ${x.ok ? x.cpuPctOneCore + "%" : "-"} | ${kb} KB | ${err} |`,
    );
  }
}

out.push("", "## Device test", "");
out.push("| Browser | Took | Clip | Picked route | Why | Picked route really played (with sound) | Best route that played |");
out.push("|---|---|---|---|---|---|---|");
for (const f of files) {
  const r = JSON.parse(readFileSync(`${dir}/${f}`, "utf8"));
  for (const [clip, p] of Object.entries(r.deviceTest.plan) as [string, { route: string; why: string }][]) {
    const runs = (r.runs as Run[]).filter((x) => x.clip === clip);
    const picked = runs.find((x) => x.route === p.route);
    const full = (x: Run) => x.ok && x.audio !== false;
    const best = runs.find(full)?.route ?? "none";
    out.push(
      `| ${r.browser} | ${r.deviceTest.seconds} s | ${clip.replace("clips/", "")} | ${p.route} | ${p.why} | ${picked ? (full(picked) ? "yes" : "no") : "n/a"} | ${best} |`,
    );
  }
}

out.push("", "## Where the browser's own answers were wrong", "");
for (const f of files) {
  const r = JSON.parse(readFileSync(`${dir}/${f}`, "utf8"));
  out.push(`**${r.browser}** (${r.deviceTest.mismatches.length})`, "");
  for (const m of r.deviceTest.mismatches) out.push(`- ${m}`);
  out.push("");
}
writeFileSync(`${dir}/summary.md`, out.join("\n") + "\n");
console.log(out.join("\n"));
