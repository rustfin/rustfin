// The way in and the signed-in page, against a real server that each test has to itself.
import { type Browser, expect, type Page } from "@playwright/test";
import {
  ALEX,
  COMPUTER,
  expectAccessible,
  PHONE,
  Server,
  signIn,
  test as base,
  title,
  TV,
} from "./server.ts";

const test = base.extend<{ own: Server }>({
  /** Started, and not set up yet. */
  own: async ({}, use) => {
    const own = new Server();
    try {
      await own.start();
      await use(own);
    } finally {
      await own.remove();
    }
  },
  baseURL: ({ own }, use) => use(own.url),
});

const ROBIN = { name: "robin", password: "blue kettle sails" };
/** Live updates wait longer after each failed try. */
const RECOVERS = { timeout: 30_000 };

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const field = (page: Page, label: string) => page.getByLabel(label, { exact: true });
const person = (page: Page, name: string) => page.getByRole("listitem").filter({ hasText: name });
const signedInAs = (page: Page, name: string) => page.getByText(`You are signed in as ${name}`);

async function typeSignIn(page: Page, { name, password } = ALEX) {
  await field(page, "Name").fill(name);
  await field(page, "Password").fill(password);
  await button(page, "Sign in").click();
}

async function addRobin(own: Server) {
  const app = await own.app();
  const added = await app.addAccount({ ...ROBIN, role: "regular" });
  if (added.status !== 201) throw new Error(added.data.error);
  return { app, id: added.data.id };
}

/** Another person's browser. */
async function otherPage(browser: Browser, own: Server) {
  return (await browser.newContext({ baseURL: own.url })).newPage();
}

test("the whole way in: the code from the console, set up, sign out, sign in", async ({
  page,
  own,
  context,
}) => {
  await page.goto("/");
  await expect(page).toHaveURL("/set-up");
  await expect(title(page)).toHaveText("Set up Rustfin");
  await expect(page.getByText("At least 15 characters")).toBeVisible();

  const code = field(page, "Setup code");
  await code.pressSequentially("abcdefgh");
  await expect(code).toHaveValue("ABCD-EFGH");
  // The cursor stays where someone corrects a letter.
  for (let i = 0; i < 6; i++) await code.press("ArrowLeft");
  await code.press("Backspace");
  await code.press("x");
  await expect(code).toHaveValue("ABXD-EFGH");
  await field(page, "Your name").fill(ALEX.name);
  await field(page, "Password").fill(ALEX.password);
  await button(page, "Set up").click();
  await expect(page.getByRole("alert")).toContainText("That is not the setup code.");
  await expect(code).toBeFocused();

  // As someone types or pastes it who didn't look at the dashes.
  await code.fill(` ${own.code.toLowerCase().replaceAll("-", " ")}\t`);
  await expect(code).toHaveValue(own.code);
  await field(page, "Password").fill("short");
  await button(page, "Set up").click();
  await expect(page.getByRole("alert")).toContainText("too short");
  await expect(field(page, "Password")).toBeFocused();
  await field(page, "Password").fill(ALEX.password);
  await button(page, "Set up").click();

  await expect(page).toHaveURL("/account");
  await expect(signedInAs(page, "alex, an admin")).toBeVisible();
  const cookies = await context.cookies();
  expect(cookies).toMatchObject([{ name: "rustfin_http", httpOnly: true, sameSite: "Strict" }]);
  await page.reload();
  await expect(signedInAs(page, "alex")).toBeVisible();

  await button(page, "Sign out").click();
  await expect(page).toHaveURL("/sign-in");
  await expect(page.getByText("You were signed out")).toHaveCount(0);
  expect(await context.cookies()).toEqual([]);
  await page.goto("/account");
  await expect(page).toHaveURL("/sign-in");
  await typeSignIn(page);
  await expect(signedInAs(page, "alex")).toBeVisible();
});

test("who isn't known to be at home reads how to fix it, and gets in that way", async ({
  page,
  own,
}) => {
  await page.setExtraHTTPHeaders({ "x-forwarded-for": "203.0.113.9" });
  await page.goto("/");
  await expect(page.getByText("The server can't tell if you are at home. Run")).toBeVisible();
  await expect(page.locator("code")).toHaveText([
    "rustfin setup-code",
    "docker exec <container> rustfin setup-code",
  ]);
  await expect(field(page, "Setup code")).toHaveCount(0);
  await button(page, "Try again").click();
  await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
  await expectAccessible(page);
  own.run("setup-code");
  await button(page, "Try again").click();
  await expect(field(page, "Setup code")).toBeVisible();
});

test("a warning comes first when everything would be lost with the container", async ({ page }) => {
  // No test can put a folder inside a container's own disk, so this one answer is changed.
  await page.route("**/v1/setup", async (route) => {
    const status = await (await route.fetch()).json();
    await route.fulfill({ json: { ...status, data_will_be_lost: true } });
  });
  await page.goto("/set-up");
  await expect(page.getByRole("heading", { name: "Attach a folder first" })).toBeVisible();
  await expect(field(page, "Setup code")).toBeVisible();
  await expectAccessible(page);
});

test("someone else finished first", async ({ page, own }) => {
  await page.goto("/set-up");
  await field(page, "Setup code").fill(own.code);
  await field(page, "Your name").fill("sam");
  await field(page, "Password").fill(ALEX.password);
  await own.claim();
  await button(page, "Set up").click();
  await expect(title(page)).toHaveText("Already set up");
  await expectAccessible(page);
  await page.getByRole("link", { name: "Sign in" }).click();
  await expect(page).toHaveURL("/sign-in");
  await expect(title(page)).toHaveText("Sign in");
});

test("a person is added, switched off and removed, with the password typed again", async ({
  page,
  own,
}) => {
  await own.claim();
  await signIn(page);
  await page.goto("/account");
  own.letTimePass();
  const dialog = page.getByRole("dialog");
  const again = dialog.getByLabel("Password", { exact: true });

  await button(page, "Add a person").click();
  await expect(field(page, "Name")).toBeFocused();
  await field(page, "Name").fill(ROBIN.name);
  await field(page, "Their password").fill(ROBIN.password);
  await button(page, "Add").click();
  await expect(dialog).toHaveAccessibleName("Type your password again");
  await expect(again).toBeFocused();
  await expectAccessible(page);

  // Changed their mind: nothing is said, nothing happened, and the form is as it was.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(button(page, "Add")).toBeFocused();
  await expect(field(page, "Name")).toHaveValue(ROBIN.name);
  await expect(person(page, "robin")).toHaveCount(0);

  await button(page, "Add").click();
  await again.fill("not the password");
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("alert")).toHaveText("That is not your password. Try again.");
  await expect(again).toBeFocused();
  await again.fill(ALEX.password);
  await page.keyboard.press("Enter");
  // It goes on by itself.
  await expect(page.getByText("robin is added.")).toBeVisible();
  await expect(dialog).toBeHidden();
  await expect(button(page, "Add a person")).toBeFocused();
  await expect(person(page, "robin")).toContainText("Regular user, switched on");

  own.letTimePass();
  await button(page, "Switch off robin").click();
  await again.fill(ALEX.password);
  await page.keyboard.press("Enter");
  await expect(person(page, "robin")).toContainText("off: switched off by an admin");
  await expect(button(page, "Switch on robin")).toBeFocused();
  await button(page, "Switch on robin").click();
  await expect(person(page, "robin")).toContainText("Regular user, switched on");

  await button(page, "Remove alex").click();
  await expect(dialog).toHaveAccessibleName("Remove alex?");
  await button(page, "Remove").click();
  await expect(person(page, "alex").getByRole("alert")).toHaveText(
    "This is the last admin who can sign in. Make someone else an admin first.",
  );

  await button(page, "Remove robin").click();
  await expect(dialog).toHaveAccessibleName("Remove robin?");
  await expect(button(page, "Cancel")).toBeFocused();
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(button(page, "Remove robin")).toBeFocused();
  await button(page, "Remove robin").click();
  await button(page, "Remove").click();
  await expect(person(page, "robin")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "People" })).toBeFocused();
});

test("a regular user has the same buttons, and reads the server's refusal", async ({
  page,
  own,
}) => {
  await own.claim();
  await addRobin(own);
  await signIn(page, ROBIN);
  await page.goto("/account");
  await expect(signedInAs(page, "robin, a regular user")).toBeVisible();
  const said = page.getByText("Only an admin can do this.");
  await expect(said).toHaveCount(1);
  await expect(person(page, "alex")).toHaveCount(0);
  await button(page, "Switch off robin").click();
  await expect(person(page, "robin").getByRole("alert")).toHaveText("Only an admin can do this.");
  await button(page, "Add a person").click();
  await field(page, "Name").fill("sam");
  await field(page, "Their password").fill(ROBIN.password);
  await button(page, "Add").click();
  await expect(said).toHaveCount(3);
  await expectAccessible(page);
});

test("the page waits for a server that restarts, and nothing typed is lost", async ({
  page,
  own,
}) => {
  test.slow();
  await own.claim();
  await signIn(page);
  await page.goto("/account");
  await button(page, "Add a person").click();
  await field(page, "Name").fill("sam");
  await own.stop();
  const away = page.getByText("The server doesn't answer right now.");
  await expect(away).toBeVisible(RECOVERS);
  await field(page, "Their password").fill(ROBIN.password);
  await button(page, "Add").click();
  await expect(page.getByText("Check your connection and try again.")).toBeVisible();
  await expect(person(page, "alex")).toBeVisible();
  await expectAccessible(page);

  await own.start();
  await expect(away).toBeHidden(RECOVERS);
  await button(page, "Add").click();
  await expect(person(page, "sam")).toBeVisible();

  // What another device changed while the updates were away shows by itself.
  await own.stop();
  await expect(away).toBeVisible(RECOVERS);
  await own.start();
  await addRobin(own);
  await expect(person(page, "robin")).toBeVisible(RECOVERS);
});

test("a page that couldn't load comes by itself later", async ({ page, own }) => {
  await own.claim();
  await page.goto("/no/such/page");
  // The guard of the page asks for this.
  await page.route("**/v1/setup", (route) => route.abort());
  await page.getByRole("link", { name: "Go to the start page" }).click();
  await expect(title(page)).toHaveText("This page didn't load");
  await page.unroute("**/v1/setup");
  await expect(title(page)).toHaveText("Sign in", RECOVERS);
});

test("someone switched off is out at once, reads why, and comes back to the same page", async ({
  page,
  own,
}) => {
  await own.claim();
  const { app, id } = await addRobin(own);
  await signIn(page, ROBIN);
  await page.goto("/account?from=test");
  await expect(signedInAs(page, "robin")).toBeVisible();
  expect((await app.switchAccountOff(id)).status).toBe(200);
  await expect(page.getByText("You were signed out.")).toBeVisible(RECOVERS);
  await expect(page).toHaveURL(/\/sign-in\?next=/);
  await typeSignIn(page, ROBIN);
  await expect(page.getByRole("alert")).toHaveText(
    "This account is switched off. Ask an admin to switch it on.",
  );
  expect((await app.switchAccountOn(id)).status).toBe(200);
  await button(page, "Sign in").click();
  await expect(signedInAs(page, "robin")).toBeVisible();
  await expect(page).toHaveURL("/account?from=test");
});

test("a household that signs in reads that its profiles aren't shown yet, and can sign out", async ({
  page,
  own,
}) => {
  await own.claim();
  const HOME = { name: "home", password: "yellow kettle drum" };
  const app = await own.app();
  expect((await app.addHousehold(HOME)).status).toBe(201);
  await signIn(page);
  await page.goto("/account");
  await expect(person(page, "home")).toContainText("Household, switched on");
  await button(page, "Sign out").click();

  await typeSignIn(page, HOME);
  await expect(page.getByText("signed in with the household home.")).toBeVisible();
  await expect(page.getByRole("heading", { level: 2 })).toHaveCount(0);
  await expectAccessible(page);
  await page.setViewportSize({ width: 320, height: 568 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  // Nothing asks for updates that can't come, and then says the server is away.
  const asked: string[] = [];
  page.on("request", (request) => asked.push(new URL(request.url()).pathname));
  await page.reload();
  await expect(page.getByText("signed in with the household home.")).toBeVisible();
  expect(asked).toContain("/v1/me");
  expect(asked).not.toContain("/v1/live");
  await button(page, "Sign out").click();
  await expect(page).toHaveURL("/sign-in");
  await page.goto("/account");
  await expect(page).toHaveURL("/sign-in");
});

test("a page never acts for whoever signed in after it was opened", async ({ page, own }) => {
  await own.claim();
  await addRobin(own);
  await signIn(page);
  await page.goto("/account");
  await expect(button(page, "Switch off robin")).toBeVisible();
  // As in another tab, which has the same cookie.
  await signIn(page, ROBIN);
  await button(page, "Sign out Bun").first().click();
  await expect(signedInAs(page, "robin")).toBeVisible();
});

test("signing in goes to the page that was asked for, and never to another website", async ({
  page,
  own,
  baseURL,
}) => {
  await own.claim();
  await page.goto("/account?from=test");
  await expect(page).toHaveURL(`/sign-in?next=${encodeURIComponent("/account?from=test")}`);
  await typeSignIn(page);
  await expect(page).toHaveURL("/account?from=test");
  await expect(signedInAs(page, "alex")).toBeVisible();

  const elsewhere: string[] = [];
  await page.route(
    ({ hostname }) => hostname === "example.com",
    (route) => {
      elsewhere.push(route.request().url());
      return route.abort();
    },
  );
  const bad = [
    "https://example.com/",
    "//example.com/",
    "/\\example.com/",
    "/.//example.com/",
    "javascript:alert(1)",
    "http://[",
  ];
  // Signed in already, and then after typing the password.
  for (const next of bad) {
    await page.goto(`/sign-in?next=${encodeURIComponent(next)}`);
    await expect(title(page)).toHaveText(/Your account|Page not found/);
    expect(new URL(page.url()).origin, next).toBe(baseURL);
  }
  for (const next of bad) {
    await page.context().clearCookies();
    await page.goto(`/sign-in?next=${encodeURIComponent(next)}`);
    await typeSignIn(page);
    await expect(title(page)).toHaveText("Your account");
    expect(new URL(page.url()).origin, next).toBe(baseURL);
  }
  expect(elsewhere).toEqual([]);
});

test("a double click acts once, however slow it or the server is", async ({ page, own }) => {
  await own.claim();
  await addRobin(own);
  await own.app();
  await signIn(page);
  await page.goto("/account");
  const devices = page.getByRole("button", { name: "Sign out Bun" });
  await expect(devices).toHaveCount(3);
  const signedOut = page.getByText("Signed out", { exact: true });

  const sent: string[] = [];
  page.on("request", (request) => {
    if (request.method() !== "GET") sent.push(request.url().replace(/.*v1|[0-9a-f]{32}/g, ""));
  });
  /** Everything sent before now is in `sent` after it. */
  const everythingSent = () => page.evaluate(() => fetch("/health"));
  const secondHalf = async () => {
    await page.mouse.down({ clickCount: 2 });
    await page.mouse.up({ clickCount: 2 });
    await everythingSent();
  };

  // The second half comes when the first one is done, and the row could have moved.
  await devices.first().click();
  await expect(devices).toHaveCount(2);
  await secondHalf();
  await expect(signedOut).toHaveCount(1);
  await button(page, "Switch off robin").click();
  await expect(button(page, "Switch on robin")).toBeVisible();
  await secondHalf();

  // It comes while the server is still busy with the first one.
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/v1/me/devices/*", async (route) => {
    await held;
    await route.continue();
  });
  await devices.first().click();
  await secondHalf();
  answer();
  await expect(signedOut).toHaveCount(2);
  const all = page.getByRole("listitem");
  await expect(all.getByRole("alert")).toHaveCount(0);

  expect(sent).toEqual(["/me/devices/", "/accounts//switch-off", "/me/devices/"]);
});

test("signing out a device that is signed out already is no error", async ({ page, own }) => {
  await own.claim();
  const app = await own.app();
  await signIn(page);
  await page.goto("/account");
  const devices = page.getByRole("button", { name: "Sign out Bun" });
  await expect(devices).toHaveCount(2);
  await app.signOut();
  await devices.first().click();
  await devices.first().click();
  await expect(page.getByText("Signed out", { exact: true })).toHaveCount(2);
  await expect(page.getByRole("listitem").getByRole("alert")).toHaveCount(0);
});

test("a new password names the API keys, and signs out the other devices", async ({
  page,
  own,
  browser,
}) => {
  await own.claim();
  const app = await own.app();
  for (const name of ["backup script", "hallway display"]) await app.addApiKey({ name });
  await signIn(page);
  await page.goto("/account");
  const heading = page.getByRole("heading", { name: "Devices" });
  const devices = page.locator("section").filter({ has: heading });
  // The app, and the one that set the server up.
  const apps = devices.getByRole("button", { name: "Sign out Bun" });
  await expect(apps).toHaveCount(2);
  await expect(devices.getByText("This device")).toHaveCount(1);
  const other = await otherPage(browser, own);
  await signIn(other);
  await other.goto("/account");
  await expect(signedInAs(other, "alex")).toBeVisible();

  await apps.first().click();
  await expect(apps).toHaveCount(1);
  await apps.click();
  await expect(apps).toHaveCount(0);
  await expect(devices.getByText("Signed out", { exact: true })).toHaveCount(2);
  await expect(heading).toBeFocused();
  expect((await app.getMe()).status).toBe(401);

  // The form asks for the password itself, so nothing else may.
  own.letTimePass();
  await button(page, "Change password").click();
  await expect(field(page, "Current password")).toBeFocused();
  await field(page, "Current password").fill("not the password");
  await field(page, "New password").fill("nine quiet otters after lunch");
  await button(page, "Save").click();
  await expect(field(page, "Current password")).toBeFocused();
  await expect(page.getByText("That is not your password.")).toBeVisible();
  await field(page, "Current password").fill(ALEX.password);
  await button(page, "Save").click();
  await expect(page.getByText("Your password is changed.")).toBeVisible();
  await expect(page.getByText(/keep working: .*backup script/)).toContainText("hallway display");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(devices.getByRole("listitem")).toHaveCount(1);
  await expect(other.getByText("You were signed out.")).toBeVisible(RECOVERS);
  await other.context().close();
});

test("the wait after wrong tries counts down", async ({ page, own }) => {
  await own.claim();
  await page.clock.install();
  await page.goto("/sign-in");
  // Waiting for a real one would make this test depend on how fast the machine is.
  await page.route("**/v1/sign-in", (route) =>
    route.fulfill({
      status: 429,
      headers: { "retry-after": "75" },
      json: { error: "too_many_requests" },
    }),
  );
  await page.clock.pauseAt(Date.now() + 60_000);
  await typeSignIn(page);
  const error = page.getByRole("alert");
  await expect(error).toHaveText("Too many wrong tries.");
  await expect(page.getByText("You can try again in 1:15.")).toBeVisible();
  await page.clock.runFor(10_000);
  await expect(page.getByText("You can try again in 1:05.")).toBeVisible();
  await page.clock.runFor(66_000);
  await expect(page.getByText("You can try again")).toHaveCount(0);
  await expect(error).toBeEmpty();
});

test("a refusal without words, a busy server and a proxy's own page never show a number", async ({
  page,
  own,
}) => {
  await own.claim();
  await page.goto("/sign-in");
  for (const [answer, words] of [
    [{ status: 503, json: { error: "service_unavailable" } }, "The server is busy."],
    [
      { status: 500, json: { error: "internal_server_error" } },
      "Something went wrong on the server.",
    ],
    [{ status: 502, contentType: "text/html", body: "<h1>502</h1>" }, "The server doesn't answer."],
    [{ status: 403, json: { error: "forbidden" } }, "The server didn't do that."],
  ] as const) {
    await page.route("**/v1/sign-in", (route) => route.fulfill(answer));
    await typeSignIn(page);
    await expect(page.getByRole("alert")).toContainText(words);
    await expect(page.getByRole("alert")).not.toContainText(/\d/);
    await page.unroute("**/v1/sign-in");
  }
});

test("the sign-in page says when the connection isn't encrypted", async ({ page, own }) => {
  await own.claim();
  const line = page.getByText("This connection isn't encrypted");
  await page.goto("/sign-in");
  await expect(title(page)).toHaveText("Sign in");
  await expect(line).toHaveCount(0);
  // The same server, seen at an address that isn't this machine.
  const home = "http://192.168.1.2:8420";
  await page.route(`${home}/**`, async (route) => {
    const url = route.request().url().replace(home, own.url);
    await route.fulfill({ response: await route.fetch({ url }) });
  });
  await page.goto(`${home}/sign-in`);
  await expect(line).toBeVisible();
  await expectAccessible(page);
});

test.describe("with 30 people, and one of the longest names", () => {
  test.beforeEach(async ({ own, page }) => {
    await own.claim();
    const app = await own.app();
    for (const name of ["w".repeat(64), ...Array.from({ length: 28 }, (_, i) => `guest ${i}`)]) {
      expect((await app.addAccount({ name, role: "regular" })).status).toBe(201);
    }
    await signIn(page);
  });

  for (const [size, layout] of [
    [PHONE, "normal"],
    [COMPUTER, "normal"],
    [TV, "normal"],
    [TV, "tv"],
  ] as const) {
    test(`nothing stands in anyone's way at ${size.width} px, ${layout} layout`, async ({
      page,
    }) => {
      test.slow();
      await page.setViewportSize(size);
      await page.goto(`/account?layout=${layout}`);
      await expect(page.getByRole("button", { name: /^Remove / })).toHaveCount(30);
      await expectAccessible(page);
      await button(page, "Change password").click();
      await button(page, "Add a person").click();
      await expectAccessible(page);
      await button(page, `Remove ${"w".repeat(64)}`).click();
      await expect(page.getByRole("dialog")).toBeVisible();
      await expectAccessible(page);
    });
  }

  test("fits a narrow phone, with room for a thumb", async ({ page, own }) => {
    await page.setViewportSize({ width: 320, height: 568 });
    const expectFits = async () => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
      for (const stop of await page.locator("button:visible, input:not([type=checkbox])").all()) {
        const box = (await stop.boundingBox())!;
        expect(box.height).toBeGreaterThanOrEqual(44);
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual(320);
      }
    };
    await page.goto("/account");
    await expect(page.getByRole("button", { name: /^Remove / })).toHaveCount(30);
    await button(page, "Change password").click();
    await button(page, "Add a person").click();
    await expectFits();
    await button(page, `Remove ${"w".repeat(64)}`).click();
    await expectFits();
    await button(page, "Cancel").last().click();
    own.letTimePass();
    await button(page, "Switch off guest 0").click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectFits();
  });
});

for (const [size, layout] of [
  [PHONE, "normal"],
  [COMPUTER, "normal"],
  [TV, "normal"],
  [TV, "tv"],
] as const) {
  test(`setting up stands in nobody's way at ${size.width} px, ${layout} layout`, async ({
    page,
  }) => {
    await page.setViewportSize(size);
    await page.goto(`/set-up?layout=${layout}`);
    await button(page, "Set up").click();
    await expect(page.getByRole("alert")).toHaveText("Fill in the code, your name and a password.");
    await expectAccessible(page);
    await page.setViewportSize({ width: 320, height: 568 });
    if (layout === "normal")
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  });
}

test("in the TV layout the arrow keys reach everything, dialogs included", async ({
  page,
  own,
}) => {
  await page.setViewportSize(TV);
  const focused = page.locator(":focus");
  /** Presses every arrow on everything found so far, until nothing new turns up. */
  const reached = async () => {
    const seen = new Set<string>();
    const nameOf = () =>
      focused.evaluate((node) => {
        const all = [...document.querySelectorAll("a, button, input")];
        return `${all.indexOf(node)} ${node.closest("dialog") ? "in front" : "page"}`;
      });
    const open = [await nameOf()];
    while (open.length > 0) {
      const at = open.pop()!;
      if (seen.has(at)) continue;
      seen.add(at);
      for (const key of ["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft"]) {
        await page.locator("a, button, input").nth(parseInt(at)).focus();
        await page.keyboard.press(key);
        open.push(await nameOf());
      }
    }
    return seen;
  };

  await page.goto("/set-up?layout=tv");
  // Shown after a question to the server, and the focus still finds its place.
  await expect(field(page, "Setup code")).toBeFocused();
  expect((await reached()).size).toBe(await page.locator("a, button, input").count());

  await own.claim();
  await addRobin(own);
  await signIn(page);
  await page.goto("/account");
  await expect(button(page, "Sign out")).toBeFocused();
  await expect(person(page, "robin")).toBeVisible();
  await expect(page.getByRole("button", { name: "Sign out Bun" })).toHaveCount(2);
  await button(page, "Change password").focus();
  await page.keyboard.press("Enter");
  await button(page, "Add a person").focus();
  await page.keyboard.press("Enter");
  expect((await reached()).size).toBe(await page.locator("a, button, input").count());
  // A remote has nothing but Enter to tick a box with.
  const box = page.getByRole("checkbox");
  await box.focus();
  await page.keyboard.press("Enter");
  await expect(box).toBeChecked();
  await expect(page.getByText("Type a name and a password.")).toHaveCount(0);

  await button(page, "Remove robin").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  expect([...(await reached())].filter((stop) => stop.endsWith("in front"))).toHaveLength(2);
  expect([...(await reached())].filter((stop) => stop.endsWith("page"))).toEqual([]);
  await button(page, "Remove").focus();
  own.letTimePass();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toHaveAccessibleName("Type your password again");
  await expect(focused).toHaveAttribute("type", "password");
  const inFront = await reached();
  expect(inFront.size).toBe(4);
  expect([...inFront].every((stop) => stop.endsWith("in front"))).toBe(true);
  // After the focus was lost, by a click beside the fields for one.
  await focused.evaluate((node: HTMLElement) => node.blur());
  await page.keyboard.press("ArrowDown");
  await expect(focused).toHaveAttribute("type", "password");
});
