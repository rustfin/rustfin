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
  projects: (["chromium", "firefox", "webkit"] as const).map((name) => ({
    name,
    use: { browserName: name },
  })),
});
