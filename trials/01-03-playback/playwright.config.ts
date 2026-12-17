// Playwright setup: one trial server with a short pass idle limit, three browser engines, one at a time.
import { defineConfig, devices } from "@playwright/test";

export const IDLE_SECS = 6;
const PORT = 8741;

export default defineConfig({
  testDir: "e2e",
  // One test at a time: parallel FFmpeg runs would skew the seek and start-up timings.
  workers: 1,
  fullyParallel: false,
  timeout: 120_000,
  reporter: [["list"]],
  globalTeardown: "./e2e/teardown.ts",
  use: { baseURL: `http://127.0.0.1:${PORT}`, viewport: { width: 1100, height: 900 } },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"], viewport: { width: 1100, height: 900 } } },
    { name: "firefox", use: { ...devices["Desktop Firefox"], viewport: { width: 1100, height: 900 } } },
    { name: "webkit", use: { ...devices["Desktop Safari"], viewport: { width: 1100, height: 900 } } },
  ],
  webServer: {
    command: "bun build.ts && cargo run --release",
    url: `http://127.0.0.1:${PORT}/index.html`,
    env: { TRIAL_ADDR: `127.0.0.1:${PORT}`, TRIAL_IDLE_SECS: String(IDLE_SECS) },
    timeout: 600_000,
    reuseExistingServer: false,
    stdout: "pipe",
  },
});
