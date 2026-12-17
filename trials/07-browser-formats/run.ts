// Runs the device test and every clip-by-route playback in Chromium, Firefox and WebKit (headless)
// and writes results/<browser>.json (summarize.ts turns it into results/summary.md).
// Usage: bun run.ts [chromium,firefox,webkit] [--headed]
//
// Phone mode (Chromium only) slows the browser to a phone and writes results/throttled/<label>.json:
//   bun run.ts chromium --phone=mid|low|<rate> [--net=code|all] [--cgroup=<cpu quota %>] [--only=device]
//   --phone   CPU slowdown on the page's main thread (CDP Emulation.setCPUThrottlingRate). mid and low
//             are calibrated on this machine the way DevTools' Calibrate button does (throttle.ts).
//   --net     code: Slow 4G for the pages, scripts and WASM, clips at full speed (default).
//             all: Slow 4G for everything, clips included.
//   --cgroup  instead of CDP, cap the whole browser (workers and decoders too) to this CPU quota on
//             four cores, through a systemd user scope.
// Every page gets a 412x915 touch screen, gzip from the server and a long-task counter.
import { chromium, firefox, webkit, type BrowserContext, type BrowserType, type Page } from "playwright";
import { readdirSync, readFileSync, mkdirSync, writeFileSync, readlinkSync, chmodSync } from "node:fs";
import { CLIPS } from "./src/plan";
import { ROUTES, type Route } from "./src/play";
import { PHONE, SLOW_4G, calibrateInPage } from "./throttle";

const dir = import.meta.dir;
const PORT = 8707;
const BASE = `http://127.0.0.1:${PORT}`;
const flag = (name: string) => process.argv.find((a) => a.startsWith(`--${name}=`))?.split("=")[1];
const wanted = (process.argv.slice(2).find((a) => !a.startsWith("--")) ?? "chromium,firefox,webkit").split(",");
const headless = !process.argv.includes("--headed");
const TYPES: Record<string, BrowserType> = { chromium, firefox, webkit };
const TICKS = 100; // USER_HZ on Linux
const phone = flag("phone");
const net = flag("net") ?? "code";
const cgroup = flag("cgroup");
const only = flag("only");
const label = `${cgroup ? `cgroup-${cgroup}` : phone}-net-${net}`;
if ((phone || cgroup) && wanted.join() !== "chromium") throw new Error("phone mode is Chromium only (CDP throttling)");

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

// Bytes the page downloaded, by kind, and each script or WASM file's size and time. Media bytes
// are left out: they are the clip, not the player.
function trackBytes(page: Page) {
  const bytes = { js: 0, wasm: 0, files: [] as { path: string; bytes: number; ms: number }[] };
  page.on("requestfinished", async (req) => {
    const path = new URL(req.url()).pathname;
    const kind = path.endsWith(".wasm") ? "wasm" : path.endsWith(".js") ? "js" : null;
    if (!kind) return;
    const s = await req.sizes().catch(() => null);
    if (!s) return;
    bytes[kind] += s.responseBodySize;
    bytes.files.push({ path, bytes: s.responseBodySize, ms: Math.round(req.timing().responseEnd) });
  });
  return bytes;
}

// Main-thread long tasks (over 50 ms) since the page started loading.
const LONG_TASKS = `(() => {
  const t = (window.__longTasks = { count: 0, totalMs: 0, maxMs: 0 });
  new PerformanceObserver((l) => {
    for (const e of l.getEntries()) { t.count++; t.totalMs += e.duration; t.maxMs = Math.max(t.maxMs, e.duration); }
  }).observe({ type: "longtask", buffered: true });
})()`;

// Starts the browser inside its own systemd scope, pinned to four cores. The wrapper keeps
// Playwright's pipe file descriptors (systemd-run --scope runs the command in place). It runs the
// same binary a plain headless launch uses (the headless shell), found by launching it once.
async function cgroupWrapper(): Promise<string> {
  const plain = await chromium.launchServer({ headless: true });
  const real = readlinkSync(`/proc/${plain.process().pid}/exe`);
  await plain.close();
  const path = `${dir}/results/throttled/.chrome-cgroup.sh`;
  writeFileSync(
    path,
    `#!/bin/sh\nexport XDG_RUNTIME_DIR=/run/user/$(id -u)\nexec systemd-run --user --scope -q taskset -c 0-3 "${real}" "$@"\n`,
  );
  chmodSync(path, 0o755);
  return path;
}

// Sets the quota on the running scope. Passing -p CPUQuota to systemd-run inside the wrapper was
// ignored when Playwright started it (cpu.max stayed "max"), so it is set afterwards and checked.
function capScope(pid: number, quota: string): string {
  const cg = readFileSync(`/proc/${pid}/cgroup`, "utf8").trim().split("::")[1];
  const env = { ...process.env, XDG_RUNTIME_DIR: `/run/user/${process.getuid!()}` };
  Bun.spawnSync(["systemctl", "--user", "set-property", "--runtime", cg.split("/").pop()!, `CPUQuota=${quota}%`, "CPUQuotaPeriodSec=10ms"], { env });
  const max = readFileSync(`/sys/fs/cgroup${cg}/cpu.max`, "utf8").trim();
  if (max.startsWith("max")) throw new Error(`CPU quota not applied to ${cg}`);
  return max;
}

const server = Bun.spawn(["bun", `${dir}/server.ts`, String(PORT), ...(phone || cgroup ? ["--gzip"] : [])], { stdout: "ignore", stderr: "inherit" });
await Bun.sleep(500);
mkdirSync(`${dir}/results/shots`, { recursive: true });
mkdirSync(`${dir}/results/throttled`, { recursive: true });
const rows: string[] = [];

try {
  for (const name of wanted) {
    const type = TYPES[name];
    const bs = await type.launchServer({
      headless,
      args: name === "chromium" ? ["--autoplay-policy=no-user-gesture-required"] : [],
      firefoxUserPrefs: { "media.autoplay.default": 0, "media.autoplay.blocking_policy": 0 },
      ...(cgroup ? { executablePath: await cgroupWrapper() } : {}),
    });
    const rootPid = bs.process().pid!;
    if (cgroup) console.log(`  cgroup cpu.max ${capScope(rootPid, cgroup)}`);
    const browser = await type.connect(bs.wsEndpoint());
    const version = browser.version();
    console.log(`== ${name} ${version} (headless: ${headless})`);

    // Phone mode: one touch-screen context, CPU rate calibrated on this machine.
    let ctx: BrowserContext | undefined;
    let throttle: Record<string, unknown> | undefined;
    let rate = 1;
    if (phone || cgroup) {
      ctx = await browser.newContext(PHONE);
      await ctx.addInitScript(LONG_TASKS);
      const p = await ctx.newPage();
      const calib = await calibrateInPage(p, await ctx.newCDPSession(p));
      await p.close();
      rate = cgroup ? 1 : phone === "mid" ? calib.mid! : phone === "low" ? calib.low! : Number(phone);
      if (!rate) throw new Error(`no ${phone} rate: ${JSON.stringify(calib)}`);
      throttle = { phone, cgroupQuotaPct: cgroup, cpuRate: rate, calibration: calib, net, network: SLOW_4G, screen: PHONE };
      console.log(`  calibration ${JSON.stringify(calib)}; using CPU rate ${rate}, network ${net}`);
    }
    const openPage = async (): Promise<Page> => {
      if (!ctx) return browser.newPage();
      const p = await ctx.newPage();
      const cdp = await ctx.newCDPSession(p);
      if (rate !== 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate });
      await cdp.send("Network.enable");
      const slow = { urlPattern: "", ...SLOW_4G };
      const clipsFast = { urlPattern: `${BASE}/clips/*`, latency: 0, downloadThroughput: -1, uploadThroughput: -1 };
      await cdp.send("Network.emulateNetworkConditionsByRule", { matchedNetworkConditions: net === "all" ? [slow] : [clipsFast, slow] });
      return p;
    };
    const press = (p: Page) => (ctx ? p.tap("#start") : p.click("#start"));

    // 1. Device test.
    const page = await openPage();
    const probeBytes = trackBytes(page);
    page.on("pageerror", (e) => console.log(`  page error: ${e.message}`));
    page.on("console", (m) => m.text().startsWith("probe ") && console.log(`  ${m.text()}`));
    const dt0 = performance.now();
    await page.goto(`${BASE}/probe.html`);
    await press(page);
    await page.waitForFunction(() => window.__deviceTest, null, { timeout: 15 * 60_000 });
    const deviceWallSeconds = Math.round((performance.now() - dt0) / 100) / 10;
    const device = (await page.evaluate(() => window.__deviceTest)) as {
      plan: Record<string, { route: string; why: string }>;
      mismatches: string[];
      seconds: number;
    };
    const deviceLongTasks = ctx ? await page.evaluate(() => (window as unknown as { __longTasks: unknown }).__longTasks) : undefined;
    await page.close();
    console.log(`  device test ${device.seconds} s (page load included: ${deviceWallSeconds} s), ${device.mismatches.length} API mismatches`);

    // 2. Every clip by every route, each in a fresh page so sizes and first-frame times are cold.
    // Phone mode plays the whole clip (12 s) to see if a route keeps up, and libmedia only for HDR.
    const runs: Record<string, unknown>[] = [];
    for (const clip of only === "device" ? [] : CLIPS) {
      const predicted = device.plan[clip.file].route;
      const routes: Route[] = ctx ? ROUTES.filter((r) => r !== "libmedia" || clip.hdr) : ROUTES;
      for (const route of routes) {
        const p = await openPage();
        const bytes = trackBytes(p);
        await p.goto(`${BASE}/index.html?clip=${encodeURIComponent(clip.file)}&route=${route}&max=${ctx ? 12 : 10}`);
        const cpu0 = treeCpu(rootPid);
        const t0 = performance.now();
        await press(p);
        // A mid-play picture of the HDR clip shows whether each route tone-maps or washes out.
        const shot =
          clip.hdr && !ctx
            ? p.waitForTimeout(3500).then(() =>
                p.screenshot({ path: `${dir}/results/shots/${name}-hdr-${route}.jpg`, type: "jpeg", quality: 60 }).catch(() => {}),
              )
            : null;
        let result: Record<string, unknown>;
        try {
          await p.waitForFunction(() => window.__result, null, { timeout: 120_000 });
          result = (await p.evaluate(() => window.__result)) as Record<string, unknown>;
        } catch (e) {
          result = { ok: false, error: `runner timeout: ${(e as Error).message.split("\n")[0]}` };
        }
        const wall = (performance.now() - t0) / 1000;
        await shot;
        const cpuPct = Math.round(((treeCpu(rootPid) - cpu0) / wall) * 100);
        const longTasks = ctx ? await p.evaluate(() => (window as unknown as { __longTasks: unknown }).__longTasks).catch(() => null) : undefined;
        await p.close();
        const run = { clip: clip.file, route, predicted: route === predicted, cpuPctOneCore: cpuPct, wallSeconds: Math.round(wall * 10) / 10, bytes: { ...bytes }, longTasks, ...result };
        runs.push(run);
        const lt = longTasks as { count: number; totalMs: number; maxMs: number } | undefined;
        console.log(
          `  ${clip.file.padEnd(32)} ${route.padEnd(9)} ${run.predicted ? "*" : " "} ok=${result.ok} video=${result.video} audio=${result.audio} ` +
            `first=${Math.round(Number(result.firstFrameMs ?? NaN))}ms drop=${result.framesDropped}/${result.framesShown} played=${Number(result.playedSeconds ?? 0).toFixed(1)}s ` +
            `wall=${Math.round(Number(result.playWallMs ?? NaN))}ms stalls=${result.stalls} cpu=${cpuPct}% js=${Math.round(bytes.js / 1024)}K wasm=${Math.round(bytes.wasm / 1024)}K ` +
            `${lt ? `long=${lt.count}/${Math.round(lt.totalMs)}ms/max ${Math.round(lt.maxMs)}ms ` : ""}${result.error ?? ""}`,
        );
      }
      const pr = runs.find((r) => r.clip === clip.file && r.predicted);
      rows.push(`| ${name} ${version} | ${clip.file.replace("clips/", "")} | ${predicted} | ${pr ? (pr.ok ? "played" : "failed") : "-"} |`);
    }
    const out = throttle ? `${dir}/results/throttled/${label}.json` : `${dir}/results/${name}.json`;
    writeFileSync(out, JSON.stringify({ browser: name, version, headless, throttle, deviceTest: device, deviceWallSeconds, deviceLongTasks, deviceTestBytes: probeBytes, runs }, null, 2));
    await browser.close();
    await bs.close();
  }
} finally {
  server.kill();
}
console.log(["", "| Browser | Clip | Device test picked | Picked route really |", "|---|---|---|---|", ...rows].join("\n"));
