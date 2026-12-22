// The tests in e2e/: the built web app inside the real program, in three browsers.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "e2e",
  testMatch: "*.e2e.ts",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: "list",
  // Playwright sets the variable from the server's own log, see below.
  use: { baseURL: process.env.RUSTFIN_URL },
  projects: (["chromium", "firefox", "webkit"] as const).map((name) => ({
    name,
    use: { browserName: name },
  })),
  webServer: {
    command: "e2e/server.sh",
    wait: { stderr: /is listening on (?<RUSTFIN_URL>http:\S+),/ },
    gracefulShutdown: { signal: "SIGTERM", timeout: 10_000 },
  },
});
