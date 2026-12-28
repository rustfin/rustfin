// The tests in e2e/: the built web app inside the real program, in three browsers.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "e2e",
  testMatch: "*.e2e.ts",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: "list",
  // On two busy processors WebKit takes more than the usual 5 seconds to start a film.
  expect: { timeout: 10_000 },
  // A test that fails only in CI can be looked at step by step: `bunx playwright show-trace`. Without pictures of the
  // screen: saving those kept both processors busy for so long that the next test failed too.
  use: { trace: process.env.CI ? { mode: "retain-on-failure", screenshots: false } : "off" },
  projects: (["chromium", "firefox", "webkit"] as const).map((name) => ({
    name,
    use: { browserName: name },
  })),
});
