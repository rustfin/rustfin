// Invites and reset links: making them on the signed-in page, and the pages they open.
import { type Browser, expect, type Locator, type Page, type Request } from "@playwright/test";
import type { Client } from "@rustfin/toolkit";
import {
  ALEX,
  button,
  COMPUTER,
  dealtWith,
  expectAccessible,
  field,
  hold,
  HOME,
  noteAnswers,
  otherPage,
  person,
  PHONE,
  reachedByArrows,
  ROBIN,
  type Server,
  signIn,
  problem,
  testAlone,
  title,
  TV,
} from "./server.ts";

/** Set up already. The page is at an address at home, because links aren't made at localhost. */
const test = testAlone.extend<{ app: Client }>({
  proxy: async ({ own }, use) => use({ server: await own.proxy() }),
  baseURL: HOME,
  app: [
    async ({ own }, use) => {
      await own.claim();
      await use(await own.app());
    },
    { auto: true },
  ],
});

const NEW_PASSWORD = "nine quiet otters after lunch";
const ONLY_AT_HOME = "This link only works at home";

const row = (page: Page, text: string) => page.getByRole("listitem").filter({ hasText: text });
const dialog = (page: Page) => page.getByRole("dialog");
const link = (page: Page) => field(page, "Link");
/** The same page for someone else, in a browser of their own. */
const elsewhere = async (browser: Browser) => (await browser.newContext()).newPage();

async function invite(app: Client, rights = {}) {
  const made = await app.addInvite(rights);
  if (made.status !== 201) throw new Error(made.data.error);
  return made.data;
}

async function addRobin(app: Client, role: "admin" | "regular" = "regular") {
  const password = role === "admin" ? ALEX.password : ROBIN.password;
  const added = await app.addAccount({ name: ROBIN.name, password, role });
  if (added.status !== 201) throw new Error(added.data.error);
  return added.data.id;
}

async function resetLink(app: Client, id: string) {
  const made = await app.addResetLink(id);
  if (made.status !== 201) throw new Error(made.data.error);
  return made.data;
}

async function fillJoin(page: Page, { name, password } = ROBIN) {
  await field(page, "Your name").fill(name);
  await field(page, "Password").fill(password);
}

/** The second half of a double click lands on something that just came up. */
async function expectNothingFromSecondHalf(page: Page, target: Locator) {
  const sent: string[] = [];
  const note = (request: Request) => request.method() !== "GET" && sent.push(request.url());
  page.on("request", note);
  await target.hover();
  await page.mouse.down({ clickCount: 2 });
  await page.mouse.up({ clickCount: 2 });
  // Everything sent before now is in `sent` after it.
  await page.evaluate(() => fetch("/health"));
  page.off("request", note);
  expect(sent).toEqual([]);
}

async function people(app: Client) {
  const reply = await app.listAccounts();
  if (reply.status !== 200) throw new Error(reply.data.error);
  return reply.data;
}

test("an admin copies an invite, and someone joins with exactly what it gives", async ({
  page,
  own,
  app,
  browser,
}) => {
  const films = await own.addLibrary(app, "Films");
  const shows = await own.addLibrary(app, "Shows");
  if (films.status !== 201 || shows.status !== 201) throw new Error("no libraries");
  await signIn(page);
  await page.goto("/account");
  await button(page, "Make an invite").click();
  const age = field(page, "Age limit");
  await expect(age).toBeFocused();
  // Never taken for "no limit".
  for (const wrong of ["19", "twelve", "-1"]) {
    await age.fill(wrong);
    await button(page, "Make the invite").click();
    await expect(page.getByText("Type an age from 0 to 18, or leave it empty.")).toBeVisible();
    await expect(age).toBeFocused();
  }
  await age.fill("12");
  await page.getByRole("checkbox", { name: "Shows" }).check();
  await button(page, "Make the invite").click();

  await expect(dialog(page)).toHaveAccessibleName("Your invite is ready");
  await expect(link(page)).toBeFocused();
  await expect(link(page)).toHaveValue(new RegExp(`^${HOME}/join#rf_i_`));
  await expect(dialog(page)).toContainText(ONLY_AT_HOME);
  await expect(dialog(page)).toContainText("It is shown only now.");
  const address = await link(page).inputValue();
  // The field selects itself, for whoever copies it by hand.
  const marked = () =>
    link(page).evaluate((input: HTMLInputElement) =>
      input.value.slice(input.selectionStart!, input.selectionEnd!),
    );
  await expect.poll(marked).toBe(address);
  await button(page, "Copy link").click();
  await expect(page.getByText("Copied.")).toBeVisible();
  await expect(button(page, "Copy link")).toBeFocused();
  await button(page, "Done").click();
  await expect(button(page, "Make an invite")).toBeFocused();
  // Really copied, on plain http://, where browsers hide `navigator.clipboard`.
  expect(await page.evaluate(() => isSecureContext)).toBe(false);
  await page.keyboard.press("Enter");
  await page.keyboard.press("ControlOrMeta+V");
  await expect(age).toHaveValue(address);

  const other = await elsewhere(browser);
  await other.goto(address);
  await expect(title(other)).toHaveText("Join");
  await expect(other.getByText("At least 8 characters")).toBeVisible();
  await expect(other.getByText("signed in as")).toHaveCount(0);
  await fillJoin(other);
  await button(other, "Join").click();
  await expect(other).toHaveURL("/");
  await other.goto("/account");
  await expect(other.getByText("You are signed in as robin, a regular user.")).toBeVisible();
  expect((await people(app)).find(({ name }) => name === "robin")).toMatchObject({
    role: "regular",
    rating_cap: 12,
    libraries: [shows.data.id],
    off: [],
  });

  // What only an admin can do is refused, whichever button it is.
  const refused = "Only an admin can do this.";
  await button(other, "Make an invite").click();
  await button(other, "Make the invite").click();
  await expect(other.locator("form")).toContainText(refused);
  await button(other, "Show all links").click();
  await expect(button(other, "Show all links").locator("..")).toContainText(refused);
  await button(other, "New password for robin").click();
  for (const name of ["Make a reset link", "Require a new password"]) {
    await button(other, name).click();
    await expect(problem(dialog(other))).toHaveText(refused);
  }
  await other.context().close();
});

test("a refused name or password leaves the link open", async ({ page, app }) => {
  await page.goto((await invite(app)).path);
  await button(page, "Join").click();
  await expect(problem(page)).toHaveText("Type a name and a password.");
  await fillJoin(page, { ...ROBIN, name: "Alex" });
  await button(page, "Join").click();
  await expect(page.getByText("already has this name")).toBeVisible();
  await expect(field(page, "Your name")).toBeFocused();
  await fillJoin(page, { ...ROBIN, password: "short" });
  await button(page, "Join").click();
  await expect(page.getByText("too short")).toBeVisible();
  await expect(field(page, "Password")).toBeFocused();
  await fillJoin(page);
  await button(page, "Join").click();
  await expect(page).toHaveURL("/");
  await page.goto("/account");
  await expect(page.getByText("You are signed in as robin")).toBeVisible();
});

test("two tabs with one invite make one account", async ({ page, app, browser }) => {
  const { path } = await invite(app);
  const other = await elsewhere(browser);
  for (const tab of [page, other]) {
    await tab.goto(path);
    await expect(title(tab)).toHaveText("Join");
  }
  await fillJoin(page);
  await button(page, "Join").click();
  await expect(page).toHaveURL("/");
  await fillJoin(other, { ...ROBIN, name: "sam" });
  await button(other, "Join").click();
  await expect(title(other)).toHaveText("Already used");
  await other.getByRole("link", { name: "Sign in" }).click();
  await expect(other).toHaveURL("/sign-in");
  expect((await people(app)).map(({ name }) => name)).toEqual(["alex", "robin"]);
  await other.context().close();
});

test("a link that doesn't work says why, and what to do next", async ({ page, app, own }) => {
  const id = await addRobin(app);
  const open = async (path: string, name: string, next: string) => {
    // A page of its own each time: the same address with another secret loads nothing by itself.
    await page.goto("about:blank");
    await page.goto(path);
    await expect(title(page)).toHaveText(name);
    await expect(problem(page)).toContainText(next);
    await expect(page.locator("input")).toHaveCount(0);
  };
  const used = await invite(app);
  await app.join({ secret: used.path.split("#")[1]!, name: "sam", password: ROBIN.password });
  await open(used.path, "Already used", "Was that you? Sign in.");
  const cancelled = await invite(app);
  await app.cancelLink(cancelled.id);
  await open(cancelled.path, "This link was cancelled", "Ask an admin for a new one.");
  const older = await resetLink(app, id);
  const newer = await resetLink(app, id);
  await open(older.path, "There is a newer link", "Use the last one you were sent.");
  const late = await invite(app);
  own.expireLinks();
  await open(newer.path, "This link is too old", "Ask an admin for a new one.");
  await open(late.path, "This link is too old", "Ask an admin for a new one.");
  const [right, reset] = [await invite(app), await resetLink(app, id)];
  const unknown = "Check that you have all of it";
  await open(right.path.slice(0, -1), "This link doesn't work", unknown);
  // Each secret on the page of the other.
  await open(right.path.replace("/join", "/set-password"), "This link doesn't work", unknown);
  await open(reset.path.replace("/set-password", "/join"), "This link doesn't work", unknown);
  for (const path of ["/join", "/set-password"]) {
    await open(path, "Open your link again", "Use the link you were sent.");
  }
  await page.getByRole("link", { name: "Go to the start page" }).click();
  await expect(title(page)).toHaveText("Sign in");
});

test("a link that ends while its page is open", async ({ page, app }) => {
  const id = await addRobin(app);
  const joining = await invite(app);
  await page.goto(joining.path);
  await fillJoin(page, { ...ROBIN, name: "sam" });
  await app.cancelLink(joining.id);
  await button(page, "Join").click();
  await expect(title(page)).toHaveText("This link was cancelled");
  await page.goto((await resetLink(app, id)).path);
  await field(page, "New password").fill(NEW_PASSWORD);
  await resetLink(app, id);
  await button(page, "Save").click();
  await expect(title(page)).toHaveText("There is a newer link");
});

test("a server that doesn't answer uses nothing up", async ({ page, app }) => {
  const { path } = await invite(app);
  await page.route("**/v1/check-link", (route) => route.abort());
  await page.goto(path);
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await expectAccessible(page);
  await button(page, "Try again").click();
  await expect(page.getByText("Nothing has changed yet.")).toBeVisible();
  await page.unroute("**/v1/check-link");
  await button(page, "Try again").click();
  await expect(field(page, "Your name")).toBeVisible();

  // It joined, and the answer got lost.
  await page.route("**/v1/join", async (route) => {
    await route.fetch();
    await route.abort();
  });
  await fillJoin(page);
  await button(page, "Join").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await page.unroute("**/v1/join");
  await button(page, "Join").click();
  await expect(title(page)).toHaveText("Already used");
});

test("the secret stays nowhere: not in the address, the way back, what is stored, or a request", async ({
  page,
  app,
  own,
}) => {
  const said: string[] = [];
  page.on("console", (line) => said.push(line.text()));
  const id = await addRobin(app);
  const [first, second] = [await invite(app), await invite(app)];
  const secrets = [first, second].map(({ path }) => path.split("#")[1]!);
  const expectClean = async () => {
    const found = await page.evaluate(() =>
      JSON.stringify([
        location.href,
        document.title,
        history.state,
        // The way back and forward of this tab.
        "navigation" in window ? window.navigation.entries().map(({ url }) => url) : [],
        { ...localStorage },
        { ...sessionStorage },
        document.cookie,
        document.documentElement.outerHTML,
      ]),
    );
    for (const secret of secrets) expect(found).not.toContain(secret);
  };
  await page.goto(`${first.path.replace("#", "?from=test#")}`);
  await expect(title(page)).toHaveText("Join");
  await expect(page).toHaveURL("/join?from=test");
  await expectClean();

  // Another link opened in the same tab.
  await page.evaluate((path) => (location.href = path), second.path.replace("#", "?from=test#"));
  await expect(page).toHaveURL("/join?from=test");
  await expect(title(page)).toHaveText("Join");
  await expectClean();
  await fillJoin(page, { ...ROBIN, name: "sam" });
  await button(page, "Join").click();
  await expect(page).toHaveURL("/");
  await expectClean();
  const states = await Promise.all(secrets.map((secret) => app.checkLink({ secret })));
  expect(states.map(({ data }) => "state" in data && data.state)).toEqual(["open", "used"]);

  // Neither the way back nor loading the page again finds one, also not the one that still works.
  await page.goBack();
  await expect(title(page)).toHaveText("Open your link again");
  await page.reload();
  await expect(title(page)).toHaveText("Open your link again");
  await page.goBack();
  await expect(title(page)).toHaveText("Open your link again");
  await expectClean();

  const reset = await resetLink(app, id);
  secrets.push(reset.path.split("#")[1]!);
  await page.goto(reset.path);
  await expect(page).toHaveURL("/set-password");
  await expect(title(page)).toHaveText("Set a new password");
  await expectClean();
  await page.reload();
  await expect(title(page)).toHaveText("Open your link again");

  for (const secret of secrets) {
    expect(own.asked.join("\n")).not.toContain(secret);
    expect(said.join("\n")).not.toContain(secret);
  }
  expect(own.asked.join("\n")).toContain("/v1/check-link");
});

test("who is signed in already reads what joining does, and can leave", async ({ page, app }) => {
  await signIn(page);
  const { path } = await invite(app);
  await page.goto(path);
  await expect(page.getByText("This browser is signed in as alex.")).toBeVisible();
  await page.getByRole("link", { name: "Stay signed in as alex" }).click();
  await expect(page.getByText("You are signed in as alex")).toBeVisible();
  await page.goto(path);
  await fillJoin(page);
  await button(page, "Join").click();
  await expect(page).toHaveURL("/");
  await page.goto("/account");
  await expect(page.getByText("You are signed in as robin")).toBeVisible();
});

test("on a household's device a link names the household, and works for one too", async ({
  page,
  app,
}) => {
  const home = { name: "home", password: "yellow kettle drum" };
  const added = await app.addHousehold(home);
  if (added.status !== 201) throw new Error(added.data.error);
  await signIn(page, home);
  await page.goto((await invite(app)).path);
  await expect(page.getByText("This browser is signed in as home.")).toBeVisible();

  await page.goto((await resetLink(app, added.data.id)).path);
  await expect(page.getByText("This link sets a new password for home.")).toBeVisible();
  await field(page, "New password").fill("green ladder song");
  await button(page, "Save").click();
  await expect(page.getByText("You can sign in as home with it now.")).toBeVisible();
});

test("a reset for someone whose account works changes nothing until it is used", async ({
  page,
  app,
  browser,
}) => {
  await addRobin(app);
  const other = await elsewhere(browser);
  await signIn(other, ROBIN);
  await signIn(page);
  await page.goto("/account");
  await button(page, "New password for robin").click();
  await expect(dialog(page)).toContainText("Nothing changes until it is used");
  // The safe answer first.
  await expect(button(page, "Cancel")).toBeFocused();
  await button(page, "Make a reset link").click();
  await expect(link(page)).toBeFocused();
  await expect(link(page)).toHaveValue(new RegExp(`^${HOME}/set-password#rf_r_`));
  await expect(dialog(page)).toContainText("Send this link to robin.");
  const address = await link(page).inputValue();
  await button(page, "Done").click();
  await expect(button(page, "New password for robin")).toBeFocused();
  await expect(person(page, "robin")).toContainText("Regular user, switched on");

  await other.goto("/account");
  await expect(other.getByText("You are signed in as robin")).toBeVisible();
  await other.goto(address);
  await expect(other.getByText("This link sets a new password for robin.")).toBeVisible();
  await expect(other.getByText("At least 8 characters, and hard to guess.")).toBeVisible();
  await expect(other.getByText("Apps that use an API key keep working.")).toBeVisible();
  await expect(other.getByText("This browser stays signed in as")).toHaveCount(0);
  // For a password manager.
  await expect(other.locator("form [autocomplete=username]")).toHaveValue("robin");
  await field(other, "New password").fill(NEW_PASSWORD);
  await button(other, "Save").click();
  await expect(title(other)).toHaveText("New password saved");
  await expect(problem(other)).toHaveText("You can sign in as robin with it now.");
  await expectAccessible(other);
  // It was signed out here too, so this is no way around the new password.
  await other.getByRole("link", { name: "Sign in" }).click();
  await expect(other).toHaveURL("/sign-in?name=robin");
  await expect(field(other, "Name")).toHaveValue("robin");
  await field(other, "Password").fill(NEW_PASSWORD);
  await button(other, "Sign in").click();
  await expect(other).toHaveURL("/");
  await other.goto("/account");
  await expect(other.getByText("You are signed in as robin")).toBeVisible();
  await other.context().close();
});

test("someone who must set a new password is kept out until then, and reads what is left", async ({
  page,
  app,
  own,
}) => {
  const id = await addRobin(app);
  await signIn(page);
  await page.goto("/account");
  own.letTimePass();
  await button(page, "New password for robin").click();
  await expect(dialog(page)).toContainText("signs robin out everywhere, and keeps them out");
  await button(page, "Require a new password").click();
  // On top of the first dialog.
  const again = page.getByRole("dialog", { name: "Type your password again" });
  await again.getByLabel("Password", { exact: true }).fill(ALEX.password);
  await page.keyboard.press("Enter");
  await expect(page.getByText("robin is signed out, and can't sign in until")).toBeFocused();
  await expect(button(page, "Require a new password")).toHaveCount(0);
  await expect(person(page, "robin")).toContainText("off: needs a new password");
  await button(page, "Make a reset link").click();
  const address = await link(page).inputValue();
  await button(page, "Done").click();

  await page.goto(address);
  await expect(page.getByText("This browser stays signed in as alex.")).toBeVisible();
  await field(page, "New password").fill(NEW_PASSWORD);
  await button(page, "Save").click();
  await expect(problem(page)).toContainText("this browser is still signed in as alex");
  await page.getByRole("link", { name: "Go to your account" }).click();
  await expect(person(page, "robin")).toContainText("Regular user, switched on");

  // Another reason is left: never "sign in".
  await app.confirmPassword({ password: ALEX.password });
  await app.switchAccountOff(id);
  await page.goto((await resetLink(app, id)).path);
  await field(page, "New password").fill("seven brown bears in a boat");
  await button(page, "Save").click();
  await expect(problem(page)).toHaveText(
    "But robin can't sign in yet. The account is still off: switched off by an admin. Ask an admin about it.",
  );
  await expect(page.getByRole("link", { name: "Sign in" })).toHaveCount(0);
  await expectAccessible(page);
});

test("an admin's new password follows the rule for admins", async ({ page, app }) => {
  const id = await addRobin(app, "admin");
  await page.goto((await resetLink(app, id)).path);
  // Said before anything is typed.
  await expect(field(page, "New password")).toHaveAccessibleDescription(/^At least 15 characters/);
  await button(page, "Save").click();
  await expect(problem(page)).toHaveText("Type a new password.");
  await field(page, "New password").fill(ROBIN.password.slice(0, 12));
  await button(page, "Save").click();
  await expect(problem(page)).toContainText("An admin's needs at least 15 characters.");
  await expect(field(page, "New password")).toBeFocused();
  await field(page, "New password").fill(NEW_PASSWORD);
  await button(page, "Save").click();
  await expect(title(page)).toHaveText("New password saved");
});

test("requiring a new password of yourself is said beforehand, and signs you out", async ({
  page,
  app,
}) => {
  await signIn(page);
  await page.goto("/account");
  await button(page, "New password for alex").click();
  await expect(dialog(page)).toContainText("signs you out everywhere, here too");
  await button(page, "Require a new password").click();
  await expect(problem(dialog(page))).toContainText("last admin");
  await addRobin(app, "admin");
  await button(page, "Require a new password").click();
  await expect(page.getByText("You were signed out.")).toBeVisible();
});

test("the list of links waits for a press, and never asks for the password by itself", async ({
  page,
  app,
  own,
}) => {
  test.slow();
  const id = await addRobin(app);
  const capped = await invite(app, { rating_cap: 7 });
  await app.join({ secret: capped.path.split("#")[1]!, name: "sam", password: ROBIN.password });
  await resetLink(app, id);
  await resetLink(app, id);
  await signIn(page);
  own.letTimePass();
  await page.goto("/account");
  await expect(person(page, "sam")).toBeVisible();
  await expect(dialog(page)).toHaveCount(0);
  await button(page, "Show all links").click();
  await dialog(page).getByLabel("Password", { exact: true }).fill(ALEX.password);
  await page.keyboard.press("Enter");
  await expect(row(page, "Invite, up to age 7")).toContainText("Made by alex. Used by sam.");
  await expect(page.getByRole("heading", { name: "Invites and reset links" })).toBeFocused();
  const resets = row(page, "Reset link for robin");
  await expect(resets.first()).toContainText(/Made by alex\. Works until .*:.*\./);
  await expect(resets.last()).toContainText("Replaced by a newer link.");
  await expect(page.getByRole("button", { name: /^Cancel link: / })).toHaveCount(1);

  // Missed updates load everything on the page again. The password isn't fresh any more.
  own.letTimePass();
  await own.stop();
  const away = page.getByText("The server doesn't answer right now.");
  await expect(away).toBeVisible({ timeout: 30_000 });
  await own.start();
  const asked = page.waitForResponse("**/v1/links", { timeout: 30_000 });
  expect((await asked).status()).toBe(403);
  await expect(away).toBeHidden();
  await expect(resets).toHaveCount(2);
  await expect(dialog(page)).toHaveCount(0);
});

test("an answer that comes after its form was closed does nothing to the next one", async ({ page }) => {
  await noteAnswers(page);
  await signIn(page);
  await page.goto("/account");
  /** Sends this, closes the form, and types in it again before the answer comes. `last` is what the form waits for. */
  const send = async (open: string, typed: string[][], save: string, asked: string, last: string, count = 1) => {
    await button(page, open).click();
    for (const [label, text] of typed) await field(page, label!).fill(text!);
    const free = await hold(page, `**${asked}`);
    await button(page, save).click();
    await button(page, "Cancel").click();
    await button(page, open).click();
    const first = field(page, typed[0]![0]!);
    await first.fill("The next one");
    await dealtWith(page, last, free, count);
    return first;
  };
  const person = [["Name", ROBIN.name], ["Their password", ROBIN.password]];
  // The new one, and then the list with them.
  const name = await send("Add a person", person, "Add", "/v1/accounts", "/v1/accounts", 2);
  await expect(name).toHaveValue("The next one");
  await button(page, "Cancel").click();

  const passwords = [["Current password", ALEX.password], ["New password", NEW_PASSWORD]];
  const current = await send("Change password", passwords, "Save", "/v1/me/password", "/v1/me/api-keys");
  await expect(current).toHaveValue("The next one");
  await button(page, "Cancel").click();

  // This one is shown all the same: nobody could ever see it again.
  const age = await send("Make an invite", [["Age limit", "7"]], "Make the invite", "/v1/invites", "/v1/invites");
  await expect(link(page)).toBeVisible();
  await button(page, "Done").click();
  await expect(age).toHaveValue("The next one");
});

test("a library that is gone doesn't stand in the way of an invite", async ({ page, own, app }) => {
  const [films] = [await own.addLibrary(app, "Films"), await own.addLibrary(app, "Shows")];
  if (films.status !== 201) throw new Error(films.data.error);
  await signIn(page);
  await page.goto("/account");
  await button(page, "Make an invite").click();
  for (const name of ["Films", "Shows"]) await page.getByRole("checkbox", { name }).check();
  await app.removeLibrary(films.data.id);
  await button(page, "Make the invite").click();
  await expect(page.getByText("One of these libraries doesn't exist.")).toBeVisible();
  await expect(page.getByRole("checkbox")).toHaveCount(1);
  await button(page, "Make the invite").click();
  await expect(link(page)).toBeVisible();
});

test("cancelling a link, once, and never one that was used meanwhile", async ({ page, app }) => {
  const [first, second] = [await invite(app, { rating_cap: 7 }), await invite(app)];
  await signIn(page);
  await page.goto("/account");
  await button(page, "Show all links").click();
  // Of the double click that showed the list.
  await expectNothingFromSecondHalf(page, button(page, "Cancel link: Invite"));
  const sent: string[] = [];
  page.on("request", (request) => request.method() === "DELETE" && sent.push(request.url()));
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/v1/links/*", async (route) => {
    await held;
    await route.continue();
  });
  // Pressed again, and not as a double click, while the server takes its time.
  await button(page, "Cancel link: Invite, up to age 7").click();
  await button(page, "Cancel link: Invite, up to age 7").click();
  await button(page, "Cancel link: Invite, up to age 7").dblclick();
  answer();
  await expect(row(page, "up to age 7")).toContainText("Cancelled.");
  await expect(problem(row(page, "up to age 7"))).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Invites and reset links" })).toBeFocused();
  expect(sent).toHaveLength(1);
  expect(sent[0]).toContain(first.id);

  await app.join({ secret: second.path.split("#")[1]!, ...ROBIN });
  await button(page, "Cancel link: Invite").click();
  await expect(problem(row(page, "Used by robin."))).toHaveText(
    "This link was already used.",
  );
});

test("a link is made once, however often the button is pressed", async ({ page, app }) => {
  await addRobin(app);
  await signIn(page);
  await page.goto("/account");
  await button(page, "Show all links").click();
  await expect(page.getByText("There are no links yet.")).toBeVisible();
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/v1/accounts/*/reset-link", async (route) => {
    await held;
    await route.continue();
  });
  await button(page, "New password for robin").click();
  // Of the double click that opened the dialog.
  for (const name of ["Make a reset link", "Require a new password"]) {
    await expectNothingFromSecondHalf(page, button(page, name));
  }
  await button(page, "Make a reset link").click();
  await button(page, "One moment...").click();
  await button(page, "One moment...").click();
  answer();
  await expect(link(page)).toBeVisible();
  // Nor does one close the only sight of the link.
  await expectNothingFromSecondHalf(page, button(page, "Done"));
  await expect(link(page)).toBeVisible();
  await button(page, "Done").click();
  // The list knows what the other parts of the page change.
  await expect(row(page, "Reset link for robin")).toHaveCount(1);
  await button(page, "Remove robin").click();
  await button(page, "Remove").click();
  await expect(row(page, "Reset link for someone who was removed")).toContainText("Cancelled.");
  await button(page, "Make an invite").click();
  await button(page, "Make the invite").dblclick();
  await expect(link(page)).toBeVisible();
  await button(page, "Done").click();
  await expect(row(page, "Invite")).toHaveCount(1);
});

test("at localhost no link is made, and nothing ends", async ({ browser, app, own }) => {
  const id = await addRobin(app);
  const older = await resetLink(app, id);
  const page = await otherPage(browser, own);
  await signIn(page);
  await page.goto("/account");
  const said = "Open Rustfin by this machine's address first";
  await button(page, "Make an invite").click();
  await button(page, "Make the invite").click();
  await expect(page.locator("form")).toContainText(said);
  await expectAccessible(page);
  await button(page, "New password for robin").click();
  await button(page, "Make a reset link").click();
  await expect(dialog(page)).toContainText(said);
  await expect(link(page)).toHaveCount(0);
  await expectAccessible(page);
  // An address that counts from the next start doesn't help yet.
  const setting = { value: "https://tv.example.com" };
  expect((await app.changeSetting("http.public_address", setting)).status).toBe(200);
  const looked = page.waitForResponse("**/v1/settings");
  await button(page, "Make a reset link").click();
  await looked;
  // Back from "One moment...", with no link in its place.
  await expect(button(page, "Make a reset link")).toBeVisible();
  const links = await app.listLinks();
  expect(links.data).toMatchObject([{ id: older.id, state: "open" }]);
  await page.context().close();
});

test("links start with the public address, also at localhost", async ({ browser, app, own, page }) => {
  await addRobin(app);
  await own.stop();
  own.settings = { RUSTFIN_HTTP__PUBLIC_ADDRESS: "https://tv.example.com" };
  await own.start();
  const local = await otherPage(browser, own);
  for (const tab of [page, local]) {
    await signIn(tab);
    await tab.goto("/account");
    await button(tab, "Make an invite").click();
    await button(tab, "Make the invite").click();
    await expect(link(tab)).toHaveValue(/^https:\/\/tv\.example\.com\/join#rf_i_/);
    await expect(dialog(tab)).not.toContainText(ONLY_AT_HOME);
    await button(tab, "Done").click();
    await button(tab, "New password for robin").click();
    await button(tab, "Make a reset link").click();
    await expect(link(tab)).toHaveValue(/^https:\/\/tv\.example\.com\/set-password#rf_r_/);
    await expect(dialog(tab)).not.toContainText(ONLY_AT_HOME);
  }
  await local.context().close();
});

/** Every page, dialog and state of this piece, one after the other. */
async function* everyState(page: Page, own: Server, app: Client) {
  const long = "w".repeat(64);
  const added = await app.addAccount({ name: long, role: "regular", password: ROBIN.password });
  if (added.status !== 201) throw new Error(added.data.error);
  for (const name of ["Films", long]) await own.addLibrary(app, name);
  const ended = await invite(app);
  await app.cancelLink(ended.id);
  await signIn(page, { name: long, password: ROBIN.password });
  await page.goto((await invite(app)).path);
  await expect(page.getByText("This browser is signed in as")).toBeVisible();
  yield "join, signed in";
  await page.context().clearCookies();
  await page.goto("about:blank");
  await page.goto((await invite(app, { rating_cap: 12 })).path);
  await button(page, "Join").click();
  await expect(problem(page)).toHaveCount(1);
  yield "join, refused";
  await page.goto("about:blank");
  await page.goto(ended.path);
  await expect(title(page)).toHaveText("This link was cancelled");
  yield "an ended link";
  await signIn(page);
  await page.goto((await resetLink(app, added.data.id)).path);
  await button(page, "Save").click();
  await expect(problem(page)).toHaveCount(1);
  yield "set a password";
  await field(page, "New password").fill(NEW_PASSWORD);
  await button(page, "Save").click();
  await expect(title(page)).toHaveText("New password saved");
  yield "password set";
  await page.goto("/account");
  await button(page, "Show all links").click();
  await expect(row(page, "Reset link for")).toBeVisible();
  await button(page, "Make an invite").click();
  yield "the list and the form";
  await button(page, "Make the invite").click();
  await button(page, "Copy link").click();
  await expect(page.getByText("Copied.")).toBeVisible();
  yield "the invite";
  await button(page, "Done").click();
  await button(page, `New password for ${long}`).click();
  yield "a new password";
  await button(page, "Require a new password").click();
  await expect(page.getByText("is signed out, and can't sign in")).toBeVisible();
  yield "kept out";
  await button(page, "Make a reset link").click();
  await expect(link(page)).toBeVisible();
  yield "the reset link";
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
    app,
  }) => {
    test.slow();
    await page.setViewportSize(size);
    await page.goto(`/sign-in?layout=${layout}`);
    for await (const state of everyState(page, own, app))
      await test.step(state, () => expectAccessible(page));
  });
}

test("fits a narrow phone, with room for a thumb", async ({ page, own, app }) => {
  await page.setViewportSize({ width: 320, height: 568 });
  for await (const state of everyState(page, own, app)) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth), state).toBe(320);
    for (const stop of await page
      .locator("a:visible, button:visible, input:not([type=checkbox]):visible")
      .all()) {
      const box = (await stop.boundingBox())!;
      expect(box.height, state).toBeGreaterThanOrEqual(44);
      expect(box.x, state).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width, state).toBeLessThanOrEqual(320);
    }
  }
});

test("in the TV layout the arrow keys reach everything", async ({ page, app, own }) => {
  test.slow();
  await page.setViewportSize(TV);
  await page.goto("/sign-in?layout=tv");
  for await (const state of everyState(page, own, app)) {
    const place = (await dialog(page).count()) > 0 ? "dialog" : "body";
    const all = page.locator(place).locator("a, button, input:not([hidden])");
    await expect(page.locator(":focus")).toHaveCount(1);
    // The arrows have to find their way from wherever a page leaves the focus.
    await page.keyboard.press("ArrowDown");
    const reached = await reachedByArrows(page);
    expect(reached.size, state).toBe(await all.count());
    if (place === "dialog") expect([...reached].join(), state).not.toContain("page");
  }
  // The password is asked for on top of the open dialog, and there the arrows stay.
  await button(page, "Done").click();
  own.letTimePass();
  await button(page, "New password for alex").click();
  await button(page, "Require a new password").click();
  await expect(page.locator(":focus")).toHaveAttribute("type", "password");
  expect((await reachedByArrows(page)).size).toBe(4);
  await page.keyboard.press("Escape");
  await expect(button(page, "Require a new password")).toBeVisible();
});
