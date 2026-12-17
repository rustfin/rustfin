// Slows headless Chromium down to a mid-range phone the way Chrome DevTools does: a CPU slowdown
// calibrated against a benchmark score, Slow 4G network, and a phone-size touch screen.
import type { CDPSession, Page } from "playwright";

// DevTools' calibration targets (Settings > Throttling > Calibrate): the Lighthouse BenchmarkIndex
// score of a mid-tier phone (DevTools names a Pixel 5) and a low-tier phone (a Moto G4 Power 2022).
// Values from DevTools' CalibrationController, read 2026-12-17.
export const MID_SCORE = 1000;
export const LOW_SCORE = 264;

// DevTools' Slow 4G preset: 1.6 Mbps x 0.9 down, 750 kb/s x 0.9 up, 150 ms x 3.75 latency.
export const SLOW_4G = { latency: 562.5, downloadThroughput: 180_000, uploadThroughput: 84_375 };

export const PHONE = { viewport: { width: 412, height: 915 }, deviceScaleFactor: 2.625, isMobile: true, hasTouch: true };

const truncate = (n: number) => Number(n.toFixed(2)); // the CDP backend keeps two decimals

/**
 * The same search DevTools runs: measure the score unthrottled, bisect for the low-tier rate, then
 * bisect near low / (MID / LOW) for the mid-tier rate. `score(rate)` runs the benchmark at a rate.
 * A machine slower than a mid-tier phone gets no mid rate (DevTools says "device isn't powerful enough").
 */
export async function calibrate(score: (rate: number) => Promise<number>): Promise<{ actualScore: number; low?: number; mid?: number }> {
  const cache = new Map<number, number>();
  const run = async (rate: number) => {
    if (!cache.has(rate)) cache.set(rate, await score(rate));
    return cache.get(rate)!;
  };
  async function find(target: number, lowerRate: number, upperRate: number): Promise<number> {
    const lower = { rate: lowerRate, score: await run(lowerRate) };
    const upper = { rate: upperRate, score: await run(upperRate) };
    let rate = 0;
    for (let i = 0; i < 8; i++) {
      rate = truncate((upper.rate + lower.rate) / 2);
      const s = await run(rate);
      if (Math.abs(target - s) < 10) break; // DevTools: within 10 points is a match
      if (s < target) Object.assign(upper, { rate, score: s });
      else Object.assign(lower, { rate, score: s });
    }
    return truncate(rate);
  }
  const actualScore = await run(1);
  if (actualScore < LOW_SCORE) return { actualScore };
  const low = await find(LOW_SCORE, 1, (actualScore / LOW_SCORE) * 1.5);
  if (actualScore < MID_SCORE) return { actualScore, low };
  const r = low / (MID_SCORE / LOW_SCORE);
  return { actualScore, low, mid: await find(MID_SCORE, r - r / 4, r + r / 4) };
}

/**
 * Lighthouse's BenchmarkIndex (computeBenchmarkIndex in lighthouse core/lib/page-functions.js,
 * Copyright 2018 Google LLC, Apache-2.0), with the per-half duration DevTools passes (250 ms).
 * Runs in the page.
 */
function benchmarkIndex(ms: number): number {
  const gc = () => {
    const start = performance.now();
    let n = 0;
    while (performance.now() - start < ms) {
      let s = "";
      for (let j = 0; j < 10000; j++) s += "a";
      if (s.length === 1) throw new Error("never");
      n++;
    }
    return Math.round(n / 10 / ((performance.now() - start) / 1000));
  };
  const noGc = () => {
    const a: number[] = [];
    const b: number[] = [];
    for (let i = 0; i < 100000; i++) a[i] = b[i] = i;
    const start = performance.now();
    let n = 0;
    while (n % 10 !== 0 || performance.now() - start < ms) {
      const src = n % 2 === 0 ? a : b;
      const tgt = n % 2 === 0 ? b : a;
      for (let j = 0; j < src.length; j++) tgt[j] = src[j];
      n++;
    }
    return Math.round(n / 10 / ((performance.now() - start) / 1000));
  };
  return (gc() + noGc()) / 2;
}

/** Calibrates on a blank page of this browser, like DevTools' Calibrate button. */
export async function calibrateInPage(page: Page, cdp: CDPSession) {
  await page.goto("about:blank");
  const bench = () => page.evaluate(benchmarkIndex, 250);
  await bench(); // warm up, as DevTools does
  const r = await calibrate(async (rate) => {
    await cdp.send("Emulation.setCPUThrottlingRate", { rate });
    return bench();
  });
  await cdp.send("Emulation.setCPUThrottlingRate", { rate: 1 });
  return r;
}
