// Restoring a backup from the set-up page: real backups, and a server that really stops and comes back.
import { expect, type Page } from "@playwright/test";
import { createClient } from "@rustfin/toolkit";
import { cpSync, existsSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  ALEX,
  button,
  COMPUTER,
  expectAccessible,
  field,
  otherPage,
  PHONE,
  problem,
  reachedByArrows,
  ROBIN,
  Server,
  testAlone,
  title,
  TV,
} from "./server.ts";

/** `old` has alex, robin, and a backup without sam, who joined later. `own` is a new machine. */
const test = testAlone.extend<{ old: Server }>({
  old: async ({ own }, use) => {
    // Or it would come back at another port after the restore.
    await own.startAgain();
    const old = new Server();
    try {
      await old.start();
      await old.claim();
      await add(old, ROBIN.name);
      old.run("backup");
      await add(old, "sam");
      await use(old);
    } finally {
      await old.remove();
    }
  },
});

/** The server stops and starts again, and other tests run beside this one. */
const SOON = { timeout: 30_000 };
const LIST = /^access-record-/;
const QUESTION = /^Since .+, was anyone removed, or was anything taken away from anyone\?$/;
const ALL_OFF = "Then every account is off until an admin allows it.";
const AS_KNOWN = /^Then the server goes by what it knew on .+\. Anyone removed after that can sign in again/;
/** With Docker the first one is no command that the machine knows. */
const RECOVER = [
  "rustfin recover-admin <name>",
  "docker exec -it <container> rustfin recover-admin <name>",
];
const NO_ADMIN = "No admin will be able to sign in.";
const ENDED =
  "Nothing was restored. The restore was cancelled, waited too long for an answer, or the server started again.";
const CANCELLED = "The restore was cancelled. Nothing has changed.";
const UNSURE = "it doesn't know if the backup was restored";

async function add(server: Server, name: string) {
  const app = await server.app();
  const added = await app.addAccount({ name, password: ROBIN.password, role: "regular" });
  expect(added.status).toBe(201);
}

/** Everything beside the old server's backups goes to the new one. */
async function move(old: Server, own: Server, withList = true) {
  await old.takeBackupsTo(own);
  if (!withList)
    for (const name of readdirSync(own.backups).filter((name) => LIST.test(name)))
      rmSync(join(own.backups, name));
}

const zipIn = (server: Server) =>
  readdirSync(server.backups).find((name) => name.endsWith(".zip"))!;
const choose = (page: Page) => page.getByRole("button", { name: /^Choose: / });
const answer = (page: Page, name: string) => page.getByRole("radio", { name, exact: true });
const isRestoring = async (server: Server) => {
  const reply = await createClient({ baseUrl: server.url }).getSetup();
  return reply.status === 200 && reply.data.restoring;
};
/** None while the server is away. */
async function isOpen(server: Server) {
  const reply = await createClient({ baseUrl: server.url })
    .getSetup()
    .catch(() => undefined);
  return reply?.status === 200 ? reply.data.open : undefined;
}

async function openList(page: Page, own: Server) {
  await page.goto("/set-up/restore");
  await field(page, "Setup code").fill(own.code);
  await button(page, "Show backups").click();
  await expect(title(page)).toHaveText("Choose a backup");
}

async function openPlan(page: Page, own: Server) {
  await openList(page, own);
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
}

async function signInAs(page: Page, { name, password }: typeof ALEX) {
  await page.getByRole("link", { name: "Go to the sign-in page" }).click();
  await field(page, "Name").fill(name);
  await field(page, "Password").fill(password);
  await button(page, "Sign in").click();
}

test("a new machine starts from a backup, once the question is answered", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  const said: string[] = [];
  page.on("console", (line) => said.push(line.text()));
  const asked: string[] = [];
  page.on("request", (request) => asked.push(request.url()));

  await page.goto("/set-up");
  await page.getByRole("link", { name: "Restore a backup instead" }).click();
  await expect(page).toHaveURL("/set-up/restore");
  await expect(title(page)).toHaveText("Restore a backup");
  await button(page, "Show backups").click();
  await expect(problem(page)).toHaveText("Type the setup code.");
  await field(page, "Setup code").fill("0000-0000-0000-0000");
  await button(page, "Show backups").click();
  await expect(problem(page)).toHaveText("That is not the setup code.");
  await expect(field(page, "Setup code")).toBeFocused();
  await field(page, "Setup code").fill(own.code.toLowerCase().replaceAll("-", " "));
  await button(page, "Show backups").click();

  await expect(title(page)).toHaveText("Choose a backup");
  await expect(title(page)).toBeFocused();
  const row = page.getByRole("listitem");
  await expect(row).toHaveCount(1);
  await expect(row).toContainText(/\d+(\.\d)?\skB, Rustfin \d+\.\d+\.\d+\srustfin-[\d-]+\.zip/);
  // It says which one, also to someone who only hears the button.
  await expect(choose(page)).toHaveAccessibleName(/^Choose: \w+\s\d+,\s\d{4},\s\d+:\d\d/);
  await choose(page).click();

  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  await expect(title(page)).toBeFocused();
  await expect(page.getByText("Everyone has to sign in again")).toBeVisible();
  await expect(
    page.getByText("Accounts that are newer than the backup, and will be gone: 1."),
  ).toBeVisible();
  await expect(page.getByText("no list of who may do what")).toHaveCount(0);
  await expect(page.getByText(NO_ADMIN)).toHaveCount(0);
  await expect(page.getByText("You can restore it until")).toBeVisible();
  const question = page.getByRole("radiogroup", { name: QUESTION });
  await expect(question).toHaveAccessibleDescription(/all API keys stop working/);
  for (const name of ["No", "Yes, or I'm not sure"])
    await expect(answer(page, name)).not.toBeChecked();
  // Nothing starts without an answer.
  await button(page, "Restore").click();
  await expect(problem(page)).toHaveText("Answer this question first.");
  await expect(answer(page, "No")).toBeFocused();
  // What an answer means shows only while it is chosen, and nothing moves away from the pointer.
  await page.setViewportSize({ width: 1280, height: 1200 });
  await expect(page.getByText(AS_KNOWN)).toHaveCount(0);
  const before = await question.boundingBox();
  await answer(page, "Yes, or I'm not sure").check();
  await expect(page.getByText(ALL_OFF)).toBeVisible();
  await expect(page.getByText(NO_ADMIN)).toBeVisible();
  await expect(page.getByText(AS_KNOWN)).toHaveCount(0);
  expect(await question.boundingBox()).toEqual(before);
  await answer(page, "No").check();
  await expect(page.getByText(AS_KNOWN)).toBeVisible();
  await expect(page.getByText(ALL_OFF)).toHaveCount(0);
  await expect(page.getByText(NO_ADMIN)).toHaveCount(0);

  await button(page, "Restore").dblclick();
  await expect(title(page)).toHaveText("Restored", SOON);
  await expect(title(page)).toBeFocused();
  await expect(page.getByText("Sign in with a name and password from the backup.")).toBeVisible();
  await expect(page.getByText("recover-admin")).toHaveCount(0);
  expect(asked.filter((url) => url.endsWith("/restore/start"))).toHaveLength(1);
  expect(asked.some((url) => url.endsWith("/restore/cancel"))).toBe(false);

  // The code was nowhere but in the field and in what was sent.
  const stored = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]));
  for (const text of [...said, ...asked, page.url(), stored]) expect(text).not.toContain(own.code);
  await signInAs(page, ROBIN);
  await expect(page).toHaveURL("/");
  await page.goto("/account");
  await expect(page.getByText("You are signed in as robin")).toBeVisible();
});

test("not being sure switches everyone off, and the last page says what to run", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "Yes, or I'm not sure").check();
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  await expect(page.getByText("No admin can sign in yet. On the server's machine, run this")).toBeVisible();
  await expect(page.locator("code")).toHaveText(RECOVER);
  await signInAs(page, ALEX);
  await expect(problem(page)).toBeVisible();
  await expect(page).toHaveURL("/sign-in");
});

test("without a list of who may do what there is no question, and everyone is off", async ({
  page,
  own,
  old,
}) => {
  await move(old, own, false);
  await openPlan(page, own);
  await expect(page.getByText("This server has no list of who may do what now.")).toBeVisible();
  await expect(page.getByText(NO_ADMIN)).toBeVisible();
  await expect(page.getByRole("radio")).toHaveCount(0);
  await expect(page.getByText("will be gone")).toHaveCount(0);
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  await expect(page.locator("code")).toHaveText(RECOVER);
});

test("a machine that kept its own list asks nothing, and keeps everyone on", async ({
  page,
  old,
}) => {
  await old.loseDatabase();
  await page.goto(`${old.url}/set-up/restore`);
  await field(page, "Setup code").fill(old.code);
  await button(page, "Show backups").click();
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  await expect(page.getByRole("radio")).toHaveCount(0);
  await expect(page.getByText("API keys")).toHaveCount(0);
  await expect(page.getByText(NO_ADMIN)).toHaveCount(0);
  await expect(page.getByText("will be gone: 1.")).toBeVisible();
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  await signInAs(page, ALEX);
  await page.getByRole("button", { name: "Menu" }).click();
  await page.getByRole("link", { name: "Your account" }).click();
  await expect(page.getByText("You are signed in as alex, an admin")).toBeVisible();
});

test("without backups it says where to put one, and looks again", async ({ page, own, old }) => {
  await openList(page, own);
  await expect(problem(page)).toContainText("There is no backup to choose yet.");
  await expect(page.locator("code")).toHaveText(["backups", "access-record-….json"]);
  await button(page, "Try again").click();
  await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
  // One that is no backup stays in the list, but can't be chosen.
  writeFileSync(join(own.backups, "holiday.zip"), "no backup");
  await button(page, "Try again").click();
  const broken = page.getByRole("listitem").filter({ hasText: "holiday.zip" });
  await expect(broken).toContainText("This file can't be read as a backup.");
  await expect(broken.getByRole("button")).toHaveCount(0);
  await expect(problem(page)).toContainText("There is no backup to choose yet.");
  await old.takeBackupsTo(own);
  await button(page, "Try again").click();
  await expect(choose(page)).toHaveCount(1);
  await expect(problem(page)).toHaveCount(0);
  await expect(title(page)).toBeFocused();
  await expect(page.getByRole("listitem")).toHaveCount(2);
});

test("a backup that turns out to be damaged says so in its row, and holds nothing", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openList(page, own);
  for (const name of readdirSync(own.backups).filter((name) => name.endsWith(".zip")))
    writeFileSync(join(own.backups, name), "damaged since the list was made");
  await choose(page).click();
  await expect(problem(page.getByRole("listitem"))).toContainText("This backup can't be restored");
  await expect(choose(page)).toBeVisible();
  expect(await isRestoring(own)).toBe(false);
});

test("cancelling goes back to the list, and set-up works right after", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openPlan(page, own);
  expect(await isRestoring(own)).toBe(true);
  await button(page, "Cancel").click();
  await expect(title(page)).toHaveText("Choose a backup");
  await expect(problem(page)).toHaveText(CANCELLED);
  expect(await isRestoring(own)).toBe(false);
  await page.getByRole("link", { name: "Set up a new server instead" }).click();
  await expect(page).toHaveURL("/set-up");
  await field(page, "Setup code").fill(own.code);
  await field(page, "Your name").fill(ALEX.name);
  await field(page, "Password").fill(ALEX.password);
  await button(page, "Set up").click();
  await expect(page).toHaveURL("/");
});

test("leaving the question gives set-up free, whichever way", async ({ page, own, old }) => {
  await move(old, own);
  await page.goto("/set-up");
  await page.getByRole("link", { name: "Restore a backup instead" }).click();
  const plan = async () => {
    await expect(title(page)).toHaveText("Restore a backup");
    await field(page, "Setup code").fill(own.code);
    await button(page, "Show backups").click();
    await choose(page).click();
    await expect(title(page)).toHaveText("Restore this backup?", SOON);
  };
  await plan();
  await page.goBack();
  // At once, without a word about a restore that is running.
  await expect(title(page)).toHaveText("Set up Rustfin");
  expect(await isRestoring(own)).toBe(false);
  await page.goForward();
  await plan();
  await page.getByRole("link", { name: "Set up a new server instead" }).click();
  await expect(title(page)).toHaveText("Set up Rustfin");
  expect(await isRestoring(own)).toBe(false);
  // And without the router: another website, or a tab that is closed.
  await page.goto("/set-up/restore");
  await plan();
  await page.goto("about:blank");
  await expect.poll(() => isRestoring(own)).toBe(false);
});

/** Checks stand still from now on, as with a large backup. Returns what lets them go on. */
function holdChecks(server: Server) {
  const file = join(server.config, "hold-check");
  writeFileSync(file, "");
  return () => rmSync(file);
}

for (const [way, leave, next] of [
  ["back", (page: Page) => page.goBack(), "Set up Rustfin"],
  [
    "the link",
    (page: Page) => page.getByRole("link", { name: "Set up a new server instead" }).click(),
    "Set up Rustfin",
  ],
  ["another website", (page: Page) => page.goto("about:blank"), undefined],
] as const)
  test(`leaving during a long check gives set-up free at once: ${way}`, async ({
    page,
    own,
    old,
  }) => {
    await move(old, own);
    cpSync(join(own.backups, zipIn(own)), join(own.backups, "another.zip"));
    await page.goto("/set-up");
    await page.getByRole("link", { name: "Restore a backup instead" }).click();
    await expect(title(page)).toHaveText("Restore a backup");
    await field(page, "Setup code").fill(own.code);
    await button(page, "Show backups").click();
    const goOn = holdChecks(own);
    await expect(choose(page)).toHaveCount(2);
    const places = async () => {
      await page.evaluate(() => document.fonts.ready);
      const parts = await page.locator("h1, li, li button").all();
      return Promise.all(parts.map((part) => part.boundingBox()));
    };
    const before = await places();
    await choose(page).first().click();
    const pressed = button(page, "Checking... This can take several minutes. Keep this page open.");
    await expect(pressed).toBeFocused();
    await expect(pressed).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText("This can take several minutes.").first()).toBeVisible();
    await expect(page.getByText("This can take several minutes.").last()).toBeHidden();
    await expect(choose(page)).toHaveCount(0);
    expect(await places()).toEqual(before);
    await expect.poll(() => isRestoring(own)).toBe(true);
    await leave(page);
    if (next) await expect(title(page)).toHaveText(next);
    await expect.poll(() => isRestoring(own)).toBe(false);
    // The server still checks it, and that is in nobody's way.
    await own.claim();
    goOn();
    await page.goto("/sign-in");
    await expect(title(page)).toHaveText("Sign in");
  });

test("no row moves while a backup is checked, however long its name is", async ({ page, own, old }) => {
  await move(old, own);
  cpSync(join(own.backups, zipIn(own)), join(own.backups, `${"long-name-".repeat(8)}.zip`));
  await openList(page, own);
  await page.evaluate(() => document.fonts.ready);
  const places = async () => {
    const found = [];
    for (const width of [320, 375, 390, 768, 1280]) {
      await page.setViewportSize({ width, height: 900 });
      const parts = await page.locator("h1, li, li strong, li button").all();
      found.push(await Promise.all(parts.map((part) => part.boundingBox())));
    }
    return found;
  };
  const before = await places();
  holdChecks(own);
  const row = page.getByRole("listitem").filter({ hasText: "long-name-" });
  await row.getByRole("button").click();
  await expect(row.getByText("Keep this page open.")).toBeVisible();
  await expect(row.getByText("long-name-")).toBeHidden();
  expect(await places()).toEqual(before);
});

test("a question that the server only hears of after the page was left starts nothing", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openList(page, own);
  let arrive = () => {};
  const isLate = new Promise<void>((resolve) => (arrive = resolve));
  await page.route("**/v1/setup/restore", async (route) => {
    await isLate;
    await route.continue();
  });
  await choose(page).click();
  const [left] = await Promise.all([cancelled(page), setUpInstead(page)]);
  expect(left.status()).toBe(204);
  const [late] = await Promise.all([page.waitForResponse("**/v1/setup/restore"), arrive()]);
  expect(late.status()).toBe(409);
  expect(await isRestoring(own)).toBe(false);
});

/** The list, by the links, so that it stays the same page to the browser. */
async function openListByLink(page: Page, own: Server) {
  await page.getByRole("link", { name: "Restore a backup instead" }).click();
  await expect(title(page)).toHaveText("Restore a backup");
  await field(page, "Setup code").fill(own.code);
  await button(page, "Show backups").click();
  await expect(title(page)).toHaveText("Choose a backup");
}

const setUpInstead = (page: Page) =>
  page.getByRole("link", { name: "Set up a new server instead" }).click();
const cancelled = (page: Page) => page.waitForResponse("**/v1/setup/restore/cancel");

test("leaving works again and again during one long check, and takes nothing from the page after it", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  const goOn = holdChecks(own);
  await page.goto("/set-up");
  // The first one starts the check. The others wait until that one has ended, for one of their own.
  for (const time of [1, 2, 3]) {
    await openListByLink(page, own);
    await Promise.all([page.waitForRequest("**/v1/setup/restore"), choose(page).click()]);
    if (time === 1) await expect.poll(() => isRestoring(own)).toBe(true);
    if (time === 3) break;
    const [, heard, reply] = await Promise.all([
      setUpInstead(page),
      page.waitForResponse("**/v1/setup/restore"),
      cancelled(page),
    ]);
    expect([heard.status(), reply.status()]).toEqual([409, 204]);
    await expect(title(page)).toHaveText("Set up Rustfin");
  }
  let isTaken = false;
  page.on("request", (request) => (isTaken ||= request.url().endsWith("/restore/cancel")));
  goOn();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  expect(isTaken).toBe(false);
  expect(await isRestoring(own)).toBe(true);
});

test("leaving without a network is told once it is back, and doesn't make the link wait", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  holdChecks(own);
  await page.goto("/set-up");
  await openListByLink(page, own);
  await choose(page).click();
  await expect.poll(() => isRestoring(own)).toBe(true);
  // The first one hangs, and the browser gives up on it after 5 seconds. The next one is refused.
  let asked = 0;
  let gaveUp = 0;
  page.on("requestfailed", (request) => (gaveUp += +request.url().endsWith("/restore/cancel")));
  await page.route("**/v1/setup/restore/cancel", async (route) => {
    asked += 1;
    if (asked === 2) await route.abort();
    if (asked === 3) await route.continue();
  });
  await setUpInstead(page);
  await expect(title(page)).toHaveText("A backup is being restored");
  expect(gaveUp).toBe(0);
  await expect(title(page)).toHaveText("Set up Rustfin", SOON);
  expect(asked).toBe(3);
  expect(await isRestoring(own)).toBe(false);
});

test("a page that was left without a network doesn't touch another browser's restore", async ({
  page,
  own,
  old,
  browser,
}) => {
  await move(old, own);
  const goOn = holdChecks(own);
  await page.goto("/set-up");
  await openListByLink(page, own);
  await choose(page).click();
  await expect.poll(() => isRestoring(own)).toBe(true);
  let isBack = false;
  await page.route("**/v1/setup/restore/cancel", (route) =>
    isBack ? route.continue() : route.abort(),
  );
  await setUpInstead(page);
  await expect(title(page)).toHaveText("A backup is being restored");
  // Someone else cancels it, and starts one of their own.
  const other = await otherPage(browser, own);
  await other.goto("/set-up/restore");
  await field(other, "Setup code").fill(own.code);
  await button(other, "Cancel the restore").click();
  await expect(title(other)).toHaveText("Restore a backup");
  await field(other, "Setup code").fill(own.code);
  await button(other, "Show backups").click();
  await choose(other).click();
  goOn();
  await expect(title(other)).toHaveText("Restore this backup?", SOON);
  const late = cancelled(page);
  isBack = true;
  expect((await late).status()).toBe(204);
  expect(await isRestoring(own)).toBe(true);
  await answer(other, "No").check();
  await button(other, "Restore").click();
  await expect(title(other)).toHaveText("Restored", SOON);
  await other.context().close();
});

test("a page that was left between two questions doesn't ask again", async ({ page, own, old }) => {
  await move(old, own);
  await openList(page, own);
  let asked = 0;
  await page.route("**/v1/setup/restore", (route) => {
    asked += 1;
    return route.fulfill({ json: { plan: null } });
  });
  await Promise.all([page.waitForResponse("**/v1/setup/restore"), choose(page).click()]);
  await page.getByRole("link", { name: "Set up a new server instead" }).click();
  await expect(title(page)).toHaveText("Set up Rustfin");
  const before = asked;
  // Longer than the pause between two questions.
  await page.waitForTimeout(1_500);
  expect(asked).toBe(before);
});

test("a long check goes on until there is a plan, also when answers get lost", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openList(page, own);
  const goOn = holdChecks(own);
  const asked: number[] = [];
  await page.route("**/v1/setup/restore", async (route) => {
    asked.push(Date.now());
    // The server's own answer after 20 seconds, but early.
    if (asked.length <= 2) return route.fulfill({ json: { plan: null } });
    if (asked.length === 3)
      return route.fulfill({ status: 503, json: { error: "service_unavailable" } });
    if (asked.length === 4) {
      goOn();
      // The plan is on its way, and gets lost.
      await route.fetch();
      return route.abort();
    }
    await expect(choose(page)).toHaveCount(0);
    await expect(problem(page)).toHaveCount(0);
    return route.continue();
  });
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  expect(asked).toHaveLength(5);
  // However fast the answers come, there is a pause between two questions.
  for (const [i, at] of asked.slice(1).entries()) expect(at - asked[i]!).toBeGreaterThan(900);
});

test("after a minute without an answer the page says so, but a phone may sleep", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await page.clock.install();
  await openList(page, own);
  holdChecks(own);
  let asked = 0;
  await page.route("**/v1/setup/restore", async (route) => {
    asked += 1;
    if (asked === 1) {
      // It arrives, and nothing comes back.
      void route.fetch().catch(() => {});
      await expect.poll(() => isRestoring(own)).toBe(true);
    }
    if (asked === 2) return route.fulfill({ json: { plan: null } });
    // It stood still for an hour the first two times.
    await page.clock.fastForward(asked < 4 ? 3_600_000 : 30_000);
    await route.abort();
  });
  await choose(page).click();
  await expect(problem(page.getByRole("listitem"))).toContainText("doesn't answer", SOON);
  expect(asked).toBe(4);
  // It gave its attempt up, so that the next press has nothing beside it.
  await expect.poll(() => isRestoring(own)).toBe(false);
});

test("a page that gave up and is tried again only takes back its first try", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await page.clock.install();
  await openList(page, own);
  let isBack = false;
  await page.route("**/v1/setup/restore", async (route) => {
    if (isBack) return route.continue();
    await page.clock.fastForward(40_000);
    await route.abort();
  });
  let isHeard = false;
  await page.route("**/v1/setup/restore/cancel", (route) =>
    isHeard ? route.continue() : route.abort(),
  );
  await choose(page).click();
  await expect(problem(page.getByRole("listitem"))).toContainText("doesn't answer", SOON);
  isBack = true;
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  const late = cancelled(page);
  isHeard = true;
  expect((await late).status()).toBe(204);
  expect(await isRestoring(own)).toBe(true);
});

test("a second browser can cancel a check, and the first doesn't start it again", async ({
  page,
  own,
  old,
  browser,
}) => {
  await move(old, own);
  await openList(page, own);
  holdChecks(own);
  await choose(page).click();
  await expect.poll(() => isRestoring(own)).toBe(true);
  const other = await otherPage(browser, own);
  await other.goto("/set-up");
  await expect(title(other)).toHaveText("A backup is being restored");
  await field(other, "Setup code").fill(own.code);
  await button(other, "Cancel the restore").click();
  await expect(title(other)).toHaveText("Set up Rustfin");
  await expect(problem(page.getByRole("listitem"))).toHaveText(
    "The restore was cancelled. Nothing has changed.",
  );
  await expect(choose(page)).toBeVisible();
  expect(await isRestoring(own)).toBe(false);
  await other.context().close();
});

test("a page that comes back after someone else cancelled says so, and starts nothing", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openList(page, own);
  const goOn = holdChecks(own);
  let isBack = false;
  let asked = 0;
  await page.route("**/v1/setup/restore", async (route) => {
    if (isBack) return route.continue();
    asked += 1;
    // The server hears the first one, and the network goes away.
    if (asked === 1) void route.fetch().catch(() => {});
    await expect.poll(() => isRestoring(own)).toBe(asked === 1);
    if (asked === 1) await createClient({ baseUrl: own.url }).cancelSetupRestore({ code: own.code });
    return route.abort();
  });
  await choose(page).click();
  await expect.poll(() => asked).toBeGreaterThan(1);
  // The check it asked for is over, so a new one could start at once.
  goOn();
  await expect.poll(() => existsSync(join(own.config, "restore"))).toBe(false);
  isBack = true;
  await expect(problem(page.getByRole("listitem"))).toHaveText(
    "The restore was cancelled. Nothing has changed.",
  );
  expect(await isRestoring(own)).toBe(false);
});

test("a second browser waits, goes on by itself, and can cancel", async ({
  page,
  own,
  old,
  browser,
}) => {
  await move(old, own);
  const other = await otherPage(browser, own);
  await other.goto("/set-up");
  await field(other, "Setup code").fill(own.code);
  await field(other, "Your name").fill("sam");
  await field(other, "Password").fill(ALEX.password);
  await openPlan(page, own);
  // Nothing is taken away while someone types. The server refuses, and then the page says why.
  await button(other, "Set up").click();
  await expect(title(other)).toHaveText("A backup is being restored");
  await expect(other.getByText("If nobody confirms the restore within 15 minutes")).toBeVisible();
  await expect(title(other)).toBeFocused();
  await field(other, "Setup code").fill("0000-0000-0000-0000");
  await button(other, "Cancel the restore").click();
  await expect(problem(other)).toHaveText("That is not the setup code.");
  await field(other, "Setup code").fill(own.code);
  await button(other, "Cancel the restore").click();
  await expect(title(other)).toHaveText("Set up Rustfin");
  // Everything typed is still there.
  await expect(field(other, "Setup code")).toHaveValue(own.code);
  await expect(field(other, "Your name")).toHaveValue("sam");
  await expect(field(other, "Password")).toHaveValue(ALEX.password);
  // The first one hears of it by itself, as when the time runs out: the server says the same then.
  await expect(title(page)).toHaveText("Choose a backup", SOON);
  await expect(problem(page)).toHaveText(ENDED);

  // The screen for restoring says it too, and follows to the end.
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
  await other.goto("/set-up/restore");
  await expect(title(other)).toHaveText("A backup is being restored");
  await answer(page, "No").check();
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  await expect(title(other)).toHaveText("Already set up", SOON);
  await other.context().close();
});

test("a command on the machine holds set-up too, and only it can cancel", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openList(page, own);
  const command = own.ask("restore", zipIn(own));
  await expect.poll(() => isRestoring(own)).toBe(true);
  await choose(page).click();
  await expect(title(page)).toHaveText("A backup is being restored");
  // This page knows the code already.
  await button(page, "Cancel the restore").click();
  await expect(problem(page)).toHaveText("No restore waits for an answer here.");
  await field(page, "Setup code").fill("0000");
  command.stdin.write("stop\n");
  await expect(title(page)).toHaveText("Choose a backup", SOON);
  // What was typed there never takes the place of the code that worked.
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
});

test("a restore that fails changes nothing, and the page says so", async ({ page, own, old }) => {
  await move(old, own);
  // Stops halfway, as in a power cut, so that something can go wrong before it goes on.
  own.settings.KILL_RUSTFIN_AT = "read the live data";
  await own.startAgain();
  await page.clock.install();
  await openPlan(page, own);
  await answer(page, "No").check();
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restoring the backup", SOON);
  await own.died();
  // A proxy in front of the server answers with a page of its own.
  await page.route("**/v1/setup", (route) => route.fulfill({ status: 502, body: "<h1>502</h1>" }));
  await expect(page.getByText("This takes longer than usual.")).toHaveCount(0);
  await page.clock.fastForward(120_000);
  await expect(title(page)).toHaveText("Restoring the backup");
  await expect(page.getByText("This takes longer than usual.")).toBeVisible();
  await page.unroute("**/v1/setup");
  writeFileSync(join(own.config, "restore/rustfin.db"), "damaged in the meantime");
  delete own.settings.KILL_RUSTFIN_AT;
  await own.start();
  await expect(title(page)).toHaveText("Restore failed", SOON);
  await expect(page.getByText("Nothing has changed.")).toBeVisible();
  await button(page, "Back to the backups").click();
  await expect(choose(page)).toBeVisible();
  await expect(page.getByText(ENDED)).toHaveCount(0);
  await choose(page).click();
  await expect(title(page)).toHaveText("Restore this backup?", SOON);
});

test("a start whose answer gets lost is followed all the same", async ({ page, own, old }) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "Yes, or I'm not sure").check();
  await page.route("**/v1/setup/restore/start", async (route) => {
    await route.fetch();
    await route.abort();
  });
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Already set up", SOON);
  await expect(page.getByText(UNSURE)).toBeVisible();
  await expect(page.locator("code")).toHaveText(RECOVER);
});

test("a start whose answer only comes once the server is back still says what to run", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "Yes, or I'm not sure").check();
  await page.route("**/v1/setup/restore/start", async (route) => {
    const response = await route.fetch();
    // By the second look the page has dealt with the first.
    for (let looks = 0; looks < 2; )
      looks += await page
        .waitForResponse("**/v1/setup", SOON)
        .then((reply) => reply.json())
        .then(({ open }) => +!open);
    await route.fulfill({ response });
  });
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  await expect(page.locator("code")).toHaveText(RECOVER);
});

test("a start that takes the server too long to answer goes by the answer that was sent", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "Yes, or I'm not sure").check();
  await page.route("**/v1/setup/restore/start", async (route) => {
    await route.fetch();
    await answer(page, "No").check();
    await route.fulfill({ status: 503, json: { error: "service_unavailable" } });
  });
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Already set up", SOON);
  await expect(page.getByText(UNSURE)).toBeVisible();
  await expect(page.locator("code")).toHaveText(RECOVER);
});

test("a start without an answer isn't under way for ever", async ({ page, own, old }) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "No").check();
  // It hangs. Only its own limit ends that, here early.
  await page.route("**/v1/setup/restore/start", () => {});
  await page.evaluate(() => {
    const timeout = AbortSignal.timeout.bind(AbortSignal);
    AbortSignal.timeout = (after) => timeout(after === 30_000 ? 100 : after);
  });
  await button(page, "Restore").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await button(page, "Cancel").click();
  await expect(title(page)).toHaveText("Choose a backup");
  expect(await isRestoring(own)).toBe(false);
});

for (const isSetUp of [true, false])
  test(`a start that never arrived is no restore, ${isSetUp ? "also once someone set the server up" : "so the list comes back"}`, async ({
    page,
    own,
    old,
  }) => {
    await move(old, own);
    await openPlan(page, own);
    await answer(page, "No").check();
    // Without a network.
    await page.route("**/v1/**", (route) => route.abort());
    await button(page, "Restore").click();
    await expect(problem(page)).toContainText("The server doesn't answer.");
    await createClient({ baseUrl: own.url }).cancelSetupRestore({ code: own.code });
    if (isSetUp) await own.claim();
    await page.unroute("**/v1/**");
    if (isSetUp) {
      await expect(title(page)).toHaveText("Already set up", SOON);
      await expect(page.getByText(UNSURE)).toBeVisible();
      await expect(page.getByText("If it was restored, sign in with")).toBeVisible();
    } else {
      await expect(title(page)).toHaveText("Choose a backup", SOON);
      await expect(problem(page)).toHaveText(ENDED);
    }
  });

test("a start that is sent again and answered is known to be this page's", async ({ page, own, old }) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "No").check();
  await page.route("**/v1/setup/restore/start", (route) => route.abort(), { times: 1 });
  await button(page, "Restore").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
});

test("a server that starts again at the question restores nothing, and the page says why", async ({
  page,
  own,
  old,
}) => {
  await move(old, own);
  await openPlan(page, own);
  await own.startAgain();
  await expect(title(page)).toHaveText("Choose a backup", SOON);
  await expect(problem(page)).toHaveText(ENDED);
});

for (const press of ["Cancel", "Restore"])
  test(`a start whose answer gets lost is followed to the end, also after ${press}`, async ({
    page,
    own,
    old,
  }) => {
    await move(old, own);
    await openPlan(page, own);
    // The server restores by the first answer, whatever is sent after it.
    await answer(page, "Yes, or I'm not sure").check();
    // The first look at the server comes after the click, however slow this machine is.
    let isDown = false;
    await page.route("**/v1/setup**", (route) => (isDown ? route.abort() : route.continue()));
    await page.route("**/v1/setup/restore/**", async (route) => {
      if (!isDown && route.request().url().endsWith("/start")) await route.fetch();
      isDown = true;
      await route.abort();
    });
    await button(page, "Restore").click();
    await expect(problem(page)).toContainText("The server doesn't answer.");
    await answer(page, "No").check();
    await button(page, press).click();
    await expect(problem(page)).toContainText("The server doesn't answer.");
    await expect(title(page)).toHaveText("Restore this backup?");
    // Now it is reached again, and refuses, because it is at the restore or done with it.
    await page.unroute("**/v1/setup/restore/**");
    isDown = false;
    await expect.poll(() => isOpen(own), SOON).toBe(false);
    await button(page, press).click();
    await expect(title(page)).toHaveText("Already set up", SOON);
    await expect(page.getByText(UNSURE)).toBeVisible();
    await expect(page.locator("code")).toHaveText(RECOVER);
  });

test("a cancel that doesn't arrive can be sent again", async ({ page, own, old }) => {
  await move(old, own);
  await openPlan(page, own);
  await page.route("**/v1/setup/restore/cancel", (route) => route.abort());
  await button(page, "Cancel").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await expect(title(page)).toHaveText("Restore this backup?");
  expect(await isRestoring(own)).toBe(true);
  await page.unroute("**/v1/setup/restore/cancel");
  await button(page, "Cancel").click();
  await expect(problem(page)).toHaveText(CANCELLED);
  expect(await isRestoring(own)).toBe(false);
});

test("once it starts, neither Cancel nor leaving stops it", async ({ page, own, old }) => {
  await move(old, own);
  await openPlan(page, own);
  await answer(page, "No").check();
  const cancelled: string[] = [];
  page.on("request", (request) => {
    if (request.url().endsWith("/cancel")) cancelled.push(request.url());
  });
  let send = () => {};
  const isLate = new Promise<void>((resolve) => (send = resolve));
  await page.route("**/v1/setup/restore/start", async (route) => {
    await isLate;
    await route.continue();
  });
  await button(page, "Restore").click();
  await expect(button(page, "Starting...")).toBeVisible();
  await button(page, "Cancel").click();
  await page.getByRole("link", { name: "Set up a new server instead" }).click();
  await expect(title(page)).toHaveText("A backup is being restored");
  send();
  await expect(title(page)).toHaveText("Already set up", SOON);
  expect(cancelled).toEqual([]);
});

test("who isn't known to be at home reads the same as on the set-up page", async ({ page, own }) => {
  await page.setExtraHTTPHeaders({ "x-forwarded-for": "203.0.113.9" });
  await page.goto("/set-up/restore");
  await expect(page.getByText("The server can't tell if you are at home.")).toBeVisible();
  await expect(field(page, "Setup code")).toHaveCount(0);
  // Nothing takes the focus in a page that was only opened.
  await expect(title(page)).not.toBeFocused();
  // The long command in it breaks, and the page doesn't grow.
  await page.setViewportSize({ width: 320, height: 568 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  own.run("setup-code");
  await button(page, "Try again").click();
  await expect(field(page, "Setup code")).toBeVisible();
  // The button is gone, and the title is still the same.
  await expect(title(page)).toBeFocused();
  await page.reload();
  await expect(field(page, "Setup code")).toBeVisible();
  await expect(title(page)).not.toBeFocused();
});

test("too many wrong codes say how long to wait", async ({ page, own }) => {
  await page.goto("/set-up/restore");
  await page.route("**/v1/setup/backups", (route) =>
    route.fulfill({
      status: 429,
      headers: { "retry-after": "75" },
      json: { error: "too_many_requests" },
    }),
  );
  await field(page, "Setup code").fill(own.code);
  await button(page, "Show backups").click();
  await expect(problem(page)).toHaveText("Too many wrong tries.");
  await expect(page.getByText(/^You can try again in 1:\d\d\.$/)).toBeVisible();
});

for (const address of ["/set-up", "/set-up/restore"])
  test(`${address} says that it waits for a slow server, and only then`, async ({ page }) => {
    let arrive = () => {};
    const isLate = new Promise<void>((resolve) => (arrive = resolve));
    // It stands still until the test moves it.
    await page.clock.install({ time: 0 });
    await page.clock.pauseAt(1);
    await page.route("**/v1/setup", async (route) => {
      await isLate;
      await route.continue();
    });
    await Promise.all([page.waitForRequest("**/v1/setup"), page.goto(address)]);
    const waiting = page.getByText("Waiting for the server...");
    await page.clock.runFor(900);
    await expect(page.locator("main")).toHaveCount(0);
    await page.clock.runFor(100);
    await expect(waiting).toBeVisible();
    await page.clock.resume();
    await expect(title(page)).toHaveText(/^(Set up Rustfin|Restore a backup)$/);
    await expectAccessible(page);
    arrive();
    await expect(field(page, "Setup code")).toBeVisible();
    await expect(waiting).toHaveCount(0);
    // Or nobody who can't see the page would know that there is a form now.
    await expect(title(page)).toBeFocused();
  });

/** Every state of the screen, one after the other. */
async function* everyState(page: Page, own: Server, old: Server, layout = "normal") {
  const long = "w".repeat(64);
  const status = { open: true, data_will_be_lost: true, restoring: true };
  // Someone else restores a backup. The set-up page then says the same as this screen.
  await page.route("**/v1/setup", (route) => route.fulfill({ json: status }));
  await page.goto(`/set-up/restore?layout=${layout}`);
  await expect(title(page)).toHaveText("A backup is being restored");
  yield "held";
  // No test can put a folder inside a container's own disk either.
  status.restoring = false;
  await expect(page.getByRole("heading", { name: "Attach a folder first" })).toBeVisible();
  await button(page, "Show backups").click();
  await expect(problem(page)).toHaveCount(1);
  yield "the code";
  await page.unroute("**/v1/setup");
  await field(page, "Setup code").fill(own.code);
  await button(page, "Show backups").click();
  await expect(problem(page)).toContainText("There is no backup to choose yet.");
  yield "no backups";
  await old.takeBackupsTo(own);
  writeFileSync(join(own.backups, `${long}.zip`), "no backup");
  await button(page, "Try again").click();
  await expect(choose(page)).toBeVisible();
  yield "the list";
  // A new server knows nobody by name. This is how it looks when it does.
  await page.route("**/v1/setup/restore", async (route) => {
    const { plan } = await (await route.fetch()).json();
    await route.fulfill({ json: { plan: { ...plan, gone: 2, gone_names: ["sam", long] } } });
  });
  await choose(page).click();
  await expect(page.getByText(`so they will be gone: sam and ${long}.`)).toBeVisible(SOON);
  await button(page, "Restore").click();
  await answer(page, "Yes, or I'm not sure").check();
  yield "the question";
  // First as if it failed. The server only hears of it the second time.
  await page.route("**/v1/setup/restore/start", (route) => route.fulfill({ json: {} }));
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restoring the backup", SOON);
  // The server still answers for a moment before it stops. That is no failure.
  for (let i = 0; i < 2; i++) await page.waitForResponse("**/v1/setup", SOON);
  await expect(title(page)).toHaveText("Restoring the backup");
  yield "restoring";
  await createClient({ baseUrl: own.url }).cancelSetupRestore({ code: own.code });
  await expect(title(page)).toHaveText("Restore failed", SOON);
  yield "failed";
  await page.unroute("**/v1/setup/restore/start");
  await button(page, "Back to the backups").click();
  await choose(page).click();
  await answer(page, "Yes, or I'm not sure").check(SOON);
  await button(page, "Restore").click();
  await expect(title(page)).toHaveText("Restored", SOON);
  yield "restored";
}

for (const [size, layout] of [
  [PHONE, "normal"],
  [COMPUTER, "normal"],
  [TV, "normal"],
  [TV, "tv"],
] as const) {
  test(`nothing stands in anyone's way at ${size.width} px, ${layout} layout`, async ({
    page,
    own,
    old,
  }) => {
    test.slow();
    await page.setViewportSize(size);
    for await (const state of everyState(page, own, old, layout))
      await test.step(state, () => expectAccessible(page));
  });
}

test("fits a narrow phone, with room for a thumb", async ({ page, own, old }) => {
  test.slow();
  await page.setViewportSize({ width: 320, height: 568 });
  for await (const state of everyState(page, own, old)) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth), state).toBe(320);
    for (const stop of await page.locator("a, button, input:not([type=radio]), .tick").all()) {
      const box = (await stop.boundingBox())!;
      expect(box.height, state).toBeGreaterThanOrEqual(44);
      expect(box.x, state).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width, state).toBeLessThanOrEqual(320);
    }
  }
});

test("in the TV layout the arrow keys reach everything, the two answers included", async ({
  page,
  own,
  old,
}) => {
  test.slow();
  await page.setViewportSize(TV);
  for await (const state of everyState(page, own, old, "tv")) {
    const count = await page.locator("a, button, input").count();
    if (count === 0) continue;
    // The arrows have to find their way from wherever a page leaves the focus.
    await page.keyboard.press("ArrowDown");
    expect((await reachedByArrows(page)).size, state).toBe(count);
    if (state !== "the question") continue;
    // Moving past an answer doesn't choose it, and a remote has nothing but Enter to do that with.
    await expect(answer(page, "Yes, or I'm not sure")).toBeChecked();
    await answer(page, "Yes, or I'm not sure").focus();
    await page.keyboard.press("ArrowUp");
    await expect(answer(page, "No")).toBeFocused();
    await expect(answer(page, "No")).not.toBeChecked();
    await page.keyboard.press("Enter");
    await expect(answer(page, "No")).toBeChecked();
    await expect(title(page)).toHaveText("Restore this backup?");
    await answer(page, "Yes, or I'm not sure").check();
  }
});
