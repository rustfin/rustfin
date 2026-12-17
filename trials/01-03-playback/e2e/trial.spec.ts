// Trials 1 and 3, automated half: playback and seeking, video passes, and styled subtitles.
import { appendFileSync, mkdirSync } from "node:fs";
import { type Locator, type Page, expect, request, test } from "@playwright/test";
import { IDLE_SECS } from "../playwright.config";

mkdirSync("test-results", { recursive: true });
const record = (row: object) => appendFileSync("test-results/numbers.jsonl", `${JSON.stringify(row)}\n`);

async function waitPlaying(page: Page) {
  await page.waitForFunction(() => (window as any).trial?.video.currentTime > 1, null, { timeout: 60_000 });
}

/** Screenshot of a player, scored by the page's own subtitle colour counter. */
async function subtitleColours(page: Page, target: Locator) {
  const png = (await target.screenshot()).toString("base64");
  return page.evaluate(async (b64) => {
    const { countSubtitleColours } = await import("./common.js");
    return countSubtitleColours(b64);
  }, png);
}

for (const video of ["h264", "hevc10", "ac3"]) {
  test(`plays ${video} and lands three random seeks on the right frame`, async ({ page, browserName }) => {
    await page.goto(`/index.html?video=${video}`);
    await waitPlaying(page);
    const timecodes = new Set<string>();
    for (let i = 0; i < 3; i++) {
      const r = await page.evaluate(() => (window as any).trial.seekRandom());
      record({ kind: "seek", browserName, video, ...r });
      expect(r.currentTime).toBeGreaterThanOrEqual(r.target);
      expect(r.currentTime - r.target).toBeLessThan(2);
      // The red bar in the picture says which moment the frame is from.
      if (r.frameTime !== null) expect(Math.abs(r.frameTime - r.currentTime)).toBeLessThan(0.6);
      const clip = await page.locator("video").screenshot({ clip: { x: 0, y: 0, width: 600, height: 80 } });
      timecodes.add(clip.toString("base64"));
    }
    expect(timecodes.size, "the timecode area changed after every seek").toBe(3);
    const log = await page.locator("#log").textContent();
    expect(log).not.toContain("FATAL");
  });
}

test("a long pause keeps the pass alive", async ({ page }) => {
  await page.goto("/index.html?video=h264");
  await waitPlaying(page);
  await page.evaluate(() => (window as any).trial.video.pause());
  await page.waitForTimeout((IDLE_SECS * 2 + 2) * 1000);
  const r = await page.evaluate(() => (window as any).trial.seekRandom());
  expect(r.currentTime).toBeGreaterThanOrEqual(r.target);
  expect(await page.locator("#log").textContent()).not.toContain("refused");
});

test("media URLs work without cookies, and die when the session ends or is abandoned", async ({ page, browser }) => {
  // Ended on purpose.
  await page.goto("/index.html?video=h264");
  await waitPlaying(page);
  const s = await page.evaluate(() => (window as any).trial.session);
  const cookieless = await request.newContext({ baseURL: page.url() });
  expect((await cookieless.get(s.playlist)).status()).toBe(200);
  const seg = await cookieless.get(s.playlist.replace("index.m3u8", "1.ts"));
  expect(seg.status()).toBe(200);
  expect(seg.headers()["access-control-allow-origin"]).toBe("*");
  await page.click("#end");
  await expect(page.locator("#log")).toContainText("end session: HTTP 204");
  expect((await cookieless.get(s.playlist)).status()).toBe(403);

  // Abandoned: the tab goes away without ending anything.
  const other = await browser.newPage();
  await other.goto("/index.html?video=ac3");
  await waitPlaying(other);
  const s2 = await other.evaluate(() => (window as any).trial.session);
  await other.close();
  expect((await cookieless.get(s2.playlist)).status()).toBe(200);
  await new Promise((r) => setTimeout(r, (IDLE_SECS + 1.5) * 1000));
  expect((await cookieless.get(s2.playlist)).status()).toBe(403);
  expect((await cookieless.get(s2.playlist.replace("index.m3u8", "0.ts"))).status()).toBe(403);
  await cookieless.dispose();
});

// At 10.5 s: the cyan sign, the yellow Pacifico line and a karaoke line two syllables in.
const AT = 10.5;

// Playwright's WebKit on Linux never shows a canvas drawn from a worker (checked with a plain
// 2D fill, no JASSUB involved), so screenshots can't see JASSUB there. WebKit still has to load
// JASSUB; the picture itself is checked on a real iPhone and Mac in the device session.
const seesWorkerCanvas = (browserName: string) => browserName !== "webkit";

test("JASSUB draws the styled subtitles with the custom font", async ({ page, browserName }) => {
  const font = page.waitForResponse((r) => r.url().endsWith("/fonts/Pacifico.ttf"));
  await page.goto("/subs.html?mode=jassub");
  await waitPlaying(page);
  expect((await font).status()).toBe(200);
  const t0 = Date.now();
  await page.evaluate(() => (window as any).trial.ready);
  await page.evaluate((t) => (window as any).trial.showAt(t), AT);
  const on = await subtitleColours(page, page.locator("#wrap"));
  await page.locator("#wrap").screenshot({ path: `test-results/jassub-${browserName}.png` });
  await page.evaluate(() => document.querySelectorAll("canvas.JASSUB").forEach((c) => ((c as HTMLElement).style.visibility = "hidden")));
  const off = await subtitleColours(page, page.locator("#wrap"));
  record({ kind: "jassub", browserName, on, off, log: await page.locator("#log").textContent(), waitMs: Date.now() - t0 });
  if (!seesWorkerCanvas(browserName)) return;
  expect(on.yellow).toBeGreaterThan(300);
  expect(on.cyan).toBeGreaterThan(300);
  expect(on.magenta).toBeGreaterThan(100);
  expect(off.yellow + off.cyan + off.magenta, "the colours come from JASSUB's layer, not the video").toBeLessThan(50);
});

test("burned-in subtitles show the same styling with no browser renderer", async ({ page, browserName }) => {
  await page.goto("/subs.html?mode=burn");
  await waitPlaying(page);
  await page.evaluate((t) => (window as any).trial.showAt(t), AT);
  const n = await subtitleColours(page, page.locator("#wrap"));
  record({ kind: "burn", browserName, colours: n });
  expect(await page.locator("canvas.JASSUB").count()).toBe(0);
  // Lower than JASSUB's count: the thin yellow script strokes lose colour to video compression.
  expect(n.yellow).toBeGreaterThan(100);
  expect(n.cyan).toBeGreaterThan(300);
  expect(n.magenta).toBeGreaterThan(100);
  await page.locator("#wrap").screenshot({ path: `test-results/burn-${browserName}.png` });
});

test("plain WebVTT from the .srt shows", async ({ page, browserName }) => {
  await page.goto("/subs.html?mode=vtt");
  await waitPlaying(page);
  await page.evaluate((t) => (window as any).trial.showAt(t), 12);
  const cue = await page.evaluate(() => (window as any).trial.video.textTracks[0].activeCues?.[0]?.text);
  expect(cue).toBe("Plain subtitle line 2");
  const n = await subtitleColours(page, page.locator("#wrap"));
  record({ kind: "vtt", browserName, colours: n });
  await page.locator("#wrap").screenshot({ path: `test-results/vtt-${browserName}.png` });
});

for (const sandbox of ["allow-scripts", "allow-scripts allow-same-origin"]) {
  test(`JASSUB works in a sandboxed frame (${sandbox})`, async ({ page, browserName }) => {
    await page.goto(`/frame.html?sandbox=${encodeURIComponent(sandbox)}`);
    await expect(page.locator("#log")).toContainText("JASSUB ready", { timeout: 60_000 });
    if (browserName === "webkit" && sandbox === "allow-scripts") {
      // Known limit found in this trial: WebKit refuses hls.js's blob: media source URL in an
      // opaque-origin frame ("Not allowed to load local resource"), so the video never plays.
      // If WebKit starts allowing it, this wait fails and the finding needs updating.
      await expect(page.locator("#log")).toContainText("error at 0.00s code 4", { timeout: 15_000 });
      return;
    }
    const frame = page.frameLocator("#f");
    const handle = page.frames().find((f) => f.url().includes("subs.html"));
    if (!handle) throw new Error("no subtitle frame");
    await handle.waitForFunction(() => (window as any).trial?.video.currentTime > 1, null, { timeout: 60_000 });
    const info = await handle.evaluate(() => ({ origin: self.origin, coi: self.crossOriginIsolated, worker: (window as any).trial.worker() }));
    await handle.evaluate((t) => (window as any).trial.showAt(t), AT);
    const n = await subtitleColours(page, frame.locator("#wrap"));
    record({ kind: "frame", browserName, sandbox, info, colours: n, log: await page.locator("#log").textContent() });
    if (sandbox === "allow-scripts") expect(info.origin).toBe("null");
    if (!seesWorkerCanvas(browserName)) return;
    expect(n.yellow).toBeGreaterThan(300);
    expect(n.magenta).toBeGreaterThan(100);
  });
}

test("JASSUB with cross-origin isolation (SharedArrayBuffer, threads)", async ({ page, browserName }) => {
  await page.goto("/coi/subs.html?mode=jassub");
  await waitPlaying(page);
  await page.evaluate(() => (window as any).trial.ready);
  const coi = await page.evaluate(() => self.crossOriginIsolated);
  await page.evaluate((t) => (window as any).trial.showAt(t), AT);
  const n = await subtitleColours(page, page.locator("#wrap"));
  record({ kind: "coi", browserName, coi, colours: n, log: await page.locator("#log").textContent() });
  expect(coi).toBe(true);
  if (!seesWorkerCanvas(browserName)) return;
  expect(n.yellow).toBeGreaterThan(300);
});
