// Turns results/<browser>.json into results/summary.md (tables used in the trial write-up), and
// results/throttled/<profile>.json into results/throttled/summary.md.
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";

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

// ---- phone-speed runs ----

const tdir = `${dir}/throttled`;
if (existsSync(tdir)) {
  const t: string[] = [];
  const tfiles = readdirSync(tdir).filter((f) => f.endsWith(".json")).sort();
  // A route keeps up when it plays the whole clip in about real time: no stalls or audio gaps,
  // at most 1% of frames dropped, and no more than 5% extra wall time.
  const keepsUp = (x: Run) =>
    x.ok && x.playedSeconds >= 11.5 && x.playWallMs <= x.playedSeconds * 1050 && (x.stalls ?? 0) === 0 && (x.framesDropped ?? 0) <= 0.01 * (x.framesShown ?? 0);
  const prof = (r: Run) =>
    r.throttle.cgroupQuotaPct ? `whole browser capped at ${r.throttle.cgroupQuotaPct}% of one core, Slow 4G for code` : `CPU ${r.throttle.cpuRate}x (${r.throttle.phone}), Slow 4G ${r.throttle.net === "all" ? "for everything" : "for code"}`;
  t.push("## Every clip by every route at phone speed", "");
  t.push("Each clip played in full (12 s). `*` marks the route the device test picked. Long tasks are main-thread tasks over 50 ms: count, total, longest. Code is the scripts and WASM the page downloaded, gzipped, and when the last one finished.", "");
  t.push("| Profile | Clip | Route | Plays | Sound | First frame | Dropped / shown | Keeps up | Long tasks | Browser CPU | Code |");
  t.push("|---|---|---|---|---|---|---|---|---|---|---|");
  for (const f of tfiles) {
    const r = JSON.parse(readFileSync(`${tdir}/${f}`, "utf8"));
    for (const x of r.runs as Run[]) {
      const lt = x.longTasks;
      const kb = Math.round((x.bytes.js + x.bytes.wasm) / 1024);
      const lastMs = Math.max(0, ...x.bytes.files.map((g: Run) => g.ms));
      t.push(
        `| ${prof(r)} | ${x.clip.replace("clips/", "")} | ${x.route}${x.predicted ? " *" : ""} | ${yn(x.ok)} | ${yn(x.audio)} | ` +
          `${x.firstFrameMs ? Math.round(x.firstFrameMs) + " ms" : "-"} | ${x.framesDropped ?? "-"} / ${x.framesShown ?? "-"} | ${x.ok ? yn(keepsUp(x)) : "-"} | ` +
          `${lt ? `${lt.count}, ${Math.round(lt.totalMs)} ms, ${Math.round(lt.maxMs)} ms` : "-"} | ${x.ok ? x.cpuPctOneCore + "%" : "-"} | ${kb} KB, ${(lastMs / 1000).toFixed(1)} s |`,
      );
    }
  }
  t.push("", "## Player code on Slow 4G", "");
  t.push("| Profile | File | Gzipped | Time |", "|---|---|---|---|");
  for (const f of tfiles) {
    const r = JSON.parse(readFileSync(`${tdir}/${f}`, "utf8"));
    const seen = new Set<string>();
    for (const g of [r.deviceTestBytes, ...(r.runs as Run[]).map((x) => x.bytes)].flatMap((b) => b.files)) {
      const name = g.path.split("/").pop().replace(/-[a-z0-9]{8}\.js$/, ".js");
      if (seen.has(name) || g.bytes < 1024) continue;
      seen.add(name);
      t.push(`| ${prof(r)} | ${name} | ${Math.round(g.bytes / 1024)} KB | ${g.ms} ms |`);
    }
  }
  t.push("", "## Device test at phone speed", "");
  t.push("| Profile | Took (test only) | With page load | Long tasks | Picked |", "|---|---|---|---|---|");
  for (const f of tfiles) {
    const r = JSON.parse(readFileSync(`${tdir}/${f}`, "utf8"));
    const lt = r.deviceLongTasks;
    const picked = Object.entries(r.deviceTest.plan).map(([c, p]) => `${c.replace("clips/", "")}: ${(p as Run).route}`).join(", ");
    t.push(`| ${prof(r)} | ${r.deviceTest.seconds} s | ${r.deviceWallSeconds} s | ${lt ? `${lt.count}, ${Math.round(lt.totalMs)} ms, ${Math.round(lt.maxMs)} ms` : "-"} | ${picked} |`);
  }
  writeFileSync(`${tdir}/summary.md`, t.join("\n") + "\n");
  console.log(t.join("\n"));
}
