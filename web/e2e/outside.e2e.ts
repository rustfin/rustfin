// The page of an outside check, for a device at home, one outside, and one that gets no answer.
import { expect, type Page } from "@playwright/test";
import type { Client } from "@rustfin/toolkit";
import {
  button,
  COMPUTER,
  expectAccessible,
  PHONE,
  problem,
  reachedByArrows,
  testAlone,
  title,
  TV,
} from "./server.ts";

const SERVER = "https://films.example.com";
const ANSWER = "**/v1/outside-access/check/answer";
/** Where a visitor comes from, as a proxy tells it. */
const AT_HOME = "192.168.1.7";
const TAILSCALE = "100.100.1.7";

const test = testAlone.extend<{ app: Client }>({
  app: [
    async ({ own }, use) => {
      await own.claim();
      await own.stop();
      own.settings = {
        RUSTFIN_HTTP__PUBLIC_ADDRESS: SERVER,
        RUSTFIN_HTTP__TRUSTED_PROXIES: "127.0.0.1",
      };
      await own.start();
      await use(await own.app());
    },
    { auto: true },
  ],
});

const comeFrom = (page: Page, address: string) =>
  page.setExtraHTTPHeaders({ "X-Forwarded-For": address, "X-Forwarded-Proto": "https" });

/**
 * The server's answer to a device outside. To give it, the real one asks the internet over IPv4, and needs a public
 * address of its own over IPv6. `scripts/made-up-home.sh` has both.
 */
const comeFromOutside = (page: Page) =>
  page.route(ANSWER, (route) => route.fulfill({ json: { from: "outside", over: "ipv6" } }));

/** Starts a check, and returns the part of its link after the server's address. */
async function newLink(app: Client) {
  const made = await app.startOutsideCheck();
  if (made.status !== 201) throw new Error(made.data.error);
  expect(made.data.address).toContain(`${SERVER}/outside-check#rf_o_`);
  return made.data.address.slice(SERVER.length);
}

/** A page of its own each time: the same address with another secret loads nothing by itself. */
async function open(page: Page, link: string) {
  await page.goto("about:blank");
  await page.goto(link);
}

test("a try from home leaves the link open, and one from outside passes", async ({
  page,
  app,
}) => {
  const link = await newLink(app);
  await comeFrom(page, AT_HOME);
  await open(page, link);
  await expect(title(page)).toHaveText("This device is at home");
  await expect(problem(page)).toContainText("Your link still works.");
  await expect(page).toHaveURL("/outside-check");
  await button(page, "Try again").click();
  await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
  const check = await app.getOutsideCheck();
  expect(check.data).toMatchObject({ tried_from: "home", passed_at: null });
  await comeFromOutside(page);
  await button(page, "Try again").click();
  await expect(title(page)).toHaveText("It works");
  await expect(title(page)).toBeFocused();
  await expect(problem(page)).toContainText("Some networks don't have that yet");
  await page.getByRole("link", { name: "Open Rustfin" }).click();
  await expect(page).toHaveURL("/sign-in");
  await page.unroute(ANSWER);
  await newLink(app);
  await open(page, link);
  await expect(title(page)).toHaveText("This link doesn't work any more");
});

test("over IPv4 it says nothing about IPv6", async ({ page, app }) => {
  await page.route(ANSWER, (route) => route.fulfill({ json: { from: "outside", over: "ipv4" } }));
  await open(page, await newLink(app));
  await expect(title(page)).toHaveText("It works");
  await expect(page.getByText("IPv6")).toHaveCount(0);
});

test("no answer after a try from home says that the server can't be reached", async ({
  page,
  app,
}) => {
  await comeFrom(page, AT_HOME);
  await open(page, await newLink(app));
  await expect(title(page)).toHaveText("This device is at home");
  // Hangs, as a connection does over Wi-Fi that was switched off. The page gives up by itself.
  await page.route(ANSWER, () => {});
  await button(page, "Try again").click();
  await expect(button(page, "Checking...")).toBeFocused();
  await expect(title(page)).toHaveText("Your server didn't answer", { timeout: 25_000 });
  await expect(title(page)).toBeFocused();
  await expect(problem(page)).toContainText("rustfin outside-access status");
  // The answer before this one was another.
  await expect(page.getByText("Nothing has changed yet.")).toHaveCount(0);
  await page.unroute(ANSWER);
  await page.route(ANSWER, (route) => route.abort());
  await button(page, "Try again").click();
  await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
  await page.unroute(ANSWER);
  await comeFromOutside(page);
  await button(page, "Try again").click();
  await expect(title(page)).toHaveText("It works");
});

test("one lost connection is no news", async ({ page, app }) => {
  await comeFrom(page, AT_HOME);
  await open(page, await newLink(app));
  await expect(title(page)).toHaveText("This device is at home");
  await comeFromOutside(page);
  await page.route(ANSWER, (route) => route.abort(), { times: 1 });
  await button(page, "Try again").click();
  await expect(title(page)).toHaveText("It works");
});

test("loading the page again asks for the link, which still works", async ({ page, app }) => {
  const link = await newLink(app);
  await comeFrom(page, AT_HOME);
  await open(page, link);
  await expect(title(page)).toHaveText("This device is at home");
  await page.reload();
  await expect(title(page)).toHaveText("Open your link again");
  await comeFromOutside(page);
  await open(page, link);
  await expect(title(page)).toHaveText("It works");
});

test("another refusal is a change", async ({ page, app }) => {
  const errors = ["service_unavailable", "internal_server_error"];
  await page.route(ANSWER, (route) =>
    route.fulfill({ status: 503, json: { error: errors.shift(), message: "" } }),
  );
  await open(page, await newLink(app));
  await expect(problem(page)).toContainText("The server is busy.");
  await button(page, "Try again").click();
  await expect(problem(page)).toContainText("Something went wrong on the server");
  await expect(page.getByText("Nothing has changed yet.")).toHaveCount(0);
});

/** Every state of the page. */
async function* everyState(page: Page, app: Client) {
  const link = await newLink(app);
  for (const [from, name] of [
    [AT_HOME, "This device is at home"],
    [TAILSCALE, "The server can't tell where this device is"],
  ] as const) {
    await comeFrom(page, from);
    await open(page, link);
    await expect(title(page)).toHaveText(name);
    await button(page, "Try again").click();
    await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
    yield name;
  }
  await page.route(ANSWER, () => {});
  await open(page, link);
  await expect(page.getByText("Checking...")).toBeVisible();
  yield "asking";
  await page.unroute(ANSWER);
  await page.route(ANSWER, (route) => route.abort());
  await open(page, link);
  await expect(title(page)).toHaveText("Your server didn't answer");
  yield "no answer";
  await page.unroute(ANSWER);
  await comeFromOutside(page);
  await open(page, link);
  await expect(title(page)).toHaveText("It works");
  yield "it works";
  await page.unroute(ANSWER);
  await newLink(app);
  await open(page, link);
  await expect(title(page)).toHaveText("This link doesn't work any more");
  yield "a link that doesn't work";
  await open(page, "/outside-check");
  await expect(title(page)).toHaveText("Open your link again");
  yield "no link";
}

for (const [size, layout] of [
  [{ width: 320, height: 568 }, "normal"],
  [PHONE, "normal"],
  [COMPUTER, "normal"],
  [TV, "tv"],
] as const) {
  test(`nothing stands in anyone's way at ${size.width} px, ${layout} layout`, async ({
    page,
    app,
  }) => {
    await page.setViewportSize(size);
    await page.goto(`/sign-in?layout=${layout}`);
    for await (const state of everyState(page, app)) {
      await test.step(state, async () => {
        await expectAccessible(page);
        const [width, height] = await page.evaluate(() => {
          const { scrollWidth, scrollHeight } = document.documentElement;
          return [scrollWidth, scrollHeight];
        });
        expect(width).toBe(size.width);
        const stops = page.locator("a, button");
        for (const stop of await stops.all())
          expect((await stop.boundingBox())!.height).toBeGreaterThanOrEqual(44);
        if (layout !== "tv") return;
        expect(height).toBe(size.height);
        if ((await stops.count()) === 0) return;
        await page.keyboard.press("ArrowDown");
        expect((await reachedByArrows(page)).size).toBe(await stops.count());
      });
    }
  });
}
