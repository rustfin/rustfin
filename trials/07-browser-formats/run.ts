// Runs the device test and every clip-by-route playback in Chromium, Firefox and WebKit (headless)
// and writes results/<browser>.json plus results/summary.md.
// Usage: bun run.ts [chromium,firefox,webkit] [--headed]
import { chromium, firefox, webkit, type BrowserType, type Page } from "playwright";
import { readdirSync, readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { CLIPS } from "./src/plan";
import { ROUTES } from "./src/play";

const dir = import.meta.dir;
const PORT = 8707;
const BASE = `http://127.0.0.1:${PORT}`;
const wanted = (process.argv[2] ?? "chromium,firefox,webkit").split(",");
const headless = !process.argv.includes("--headed");
const TYPES: Record<string, BrowserType> = { chromium, firefox, webkit };
const TICKS = 100; // USER_HZ on Linux

// CPU time of a process and all its children, in seconds, from /proc.
function treeCpu(root: number): number {
  const kids = new Map<number, number[]>();
  const cpu = new Map<number, number>();
  for (const name of readdirSync("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const stat = readFileSync(`/proc/${name}/stat`, "utf8");
      const f = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
      const pid = Number(name);
      const ppid = Number(f[1]);
      cpu.set(pid, (Number(f[11]) + Number(f[12])) / TICKS);
      kids.set(ppid, [...(kids.get(ppid) ?? []), pid]);
    } catch {}
  }
  let total = 0;
  const stack = [root];
  while (stack.length) {
    const p = stack.pop()!;
    total += cpu.get(p) ?? 0;
    stack.push(...(kids.get(p) ?? []));
  }
  return total;
}

// Bytes the page downloaded, by kind. Media bytes are left out: they are the clip, not the player.
function trackBytes(page: Page) {
  const bytes = { js: 0, wasm: 0 };
  page.on("requestfinished", async (req) => {
    const path = new URL(req.url()).pathname;
    const kind = path.endsWith(".wasm") ? "wasm" : path.endsWith(".js") ? "js" : null;
    if (!kind) return;
    const s = await req.sizes().catch(() => null);
    if (s) bytes[kind] += s.responseBodySize;
  });
  return bytes;
}

const server = Bun.spawn(["bun", `${dir}/server.ts`, String(PORT)], { stdout: "ignore", stderr: "inherit" });
await Bun.sleep(500);
mkdirSync(`${dir}/results/shots`, { recursive: true });
const rows: string[] = [];

try {
  for (const name of wanted) {
    const type = TYPES[name];
    const bs = await type.launchServer({
      headless,
      args: name === "chromium" ? ["--autoplay-policy=no-user-gesture-required"] : [],
      firefoxUserPrefs: { "media.autoplay.default": 0, "media.autoplay.blocking_policy": 0 },
    });
    const rootPid = bs.process().pid!;
    const browser = await type.connect(bs.wsEndpoint());
    const version = browser.version();
    console.log(`== ${name} ${version} (headless: ${headless})`);

    // 1. Device test.
    const page = await browser.newPage();
    const probeBytes = trackBytes(page);
    page.on("pageerror", (e) => console.log(`  page error: ${e.message}`));
    page.on("console", (m) => m.text().startsWith("probe ") && console.log(`  ${m.text()}`));
    await page.goto(`${BASE}/probe.html`);
    await page.click("#start");
    await page.waitForFunction(() => window.__deviceTest, null, { timeout: 15 * 60_000 });
    const device = (await page.evaluate(() => window.__deviceTest)) as {
      plan: Record<string, { route: string; why: string }>;
      mismatches: string[];
      seconds: number;
    };
    await page.close();
    console.log(`  device test ${device.seconds} s, ${device.mismatches.length} API mismatches`);

    // 2. Every clip by every route, each in a fresh page so sizes and first-frame times are cold.
    const runs: Record<string, unknown>[] = [];
    for (const clip of CLIPS) {
      const predicted = device.plan[clip.file].route;
      for (const route of ROUTES) {
        const p = await browser.newPage();
        const bytes = trackBytes(p);
        await p.goto(`${BASE}/index.html?clip=${encodeURIComponent(clip.file)}&route=${route}&max=10`);
        const cpu0 = treeCpu(rootPid);
        const t0 = performance.now();
        await p.click("#start");
        // A mid-play picture of the HDR clip shows whether each route tone-maps or washes out.
        const shot = clip.hdr
          ? p.waitForTimeout(3500).then(() =>
              p.screenshot({ path: `${dir}/results/shots/${name}-hdr-${route}.jpg`, type: "jpeg", quality: 60 }).catch(() => {}),
            )
          : null;
        let result: Record<string, unknown>;
        try {
          await p.waitForFunction(() => window.__result, null, { timeout: 90_000 });
          result = (await p.evaluate(() => window.__result)) as Record<string, unknown>;
        } catch (e) {
          result = { ok: false, error: `runner timeout: ${(e as Error).message.split("\n")[0]}` };
        }
        const wall = (performance.now() - t0) / 1000;
        await shot;
        const cpuPct = Math.round(((treeCpu(rootPid) - cpu0) / wall) * 100);
        await p.close();
        const run = { clip: clip.file, route, predicted: route === predicted, cpuPctOneCore: cpuPct, wallSeconds: Math.round(wall * 10) / 10, bytes: { ...bytes }, ...result };
        runs.push(run);
        console.log(
          `  ${clip.file.padEnd(32)} ${route.padEnd(9)} ${run.predicted ? "*" : " "} ok=${result.ok} video=${result.video} audio=${result.audio} ` +
            `first=${Math.round(Number(result.firstFrameMs ?? NaN))}ms drop=${result.framesDropped}/${result.framesShown} cpu=${cpuPct}% js=${Math.round(bytes.js / 1024)}K wasm=${Math.round(bytes.wasm / 1024)}K ${result.error ?? ""}`,
        );
      }
      const pr = runs.find((r) => r.clip === clip.file && r.predicted);
      rows.push(`| ${name} ${version} | ${clip.file.replace("clips/", "")} | ${predicted} | ${pr ? (pr.ok ? "played" : "failed") : "-"} |`);
    }
    writeFileSync(`${dir}/results/${name}.json`, JSON.stringify({ browser: name, version, headless, deviceTest: device, deviceTestBytes: probeBytes, runs }, null, 2));
    await browser.close();
    await bs.close();
  }
} finally {
  server.kill();
}
console.log(["", "| Browser | Clip | Device test picked | Picked route really |", "|---|---|---|---|", ...rows].join("\n"));
