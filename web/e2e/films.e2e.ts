// Films: the wall, a film, playing it, and the libraries, against a real server with small test films.
import { expect, type Page } from "@playwright/test";
import type { Client, Device, LibraryDetails, PlaybackPass } from "@rustfin/toolkit";
import {
  chmodSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import {
  ALEX,
  button,
  COMPUTER,
  dealtWith,
  expectAccessible,
  ffmpeg,
  field,
  hold,
  noteAnswers,
  otherPage,
  PHONE,
  PICTURE,
  problem,
  reachedByArrows,
  ROBIN,
  runFfmpeg,
  type Server,
  signIn,
  testAlone as test,
  title,
  TV,
} from "./server.ts";

const link = (page: Page, name: string | RegExp) => page.getByRole("link", { name });
const films = (page: Page) => page.getByRole("listitem").getByRole("link");
const menu = (page: Page) => page.getByRole("button", { name: "Menu" });
const video = (page: Page) => page.locator("video");
const position = (page: Page) => page.evaluate(() => Math.round(scrollY));
const now = (page: Page) => video(page).evaluate((node: HTMLVideoElement) => node.currentTime);

/** An admin's app, and this browser signed in as them. */
async function begin(own: Server, page: Page) {
  await own.claim();
  await signIn(page);
  return own.app();
}

/**
 * Waits until no look goes on, and none is about to. From the database, because `listJobs` says that nothing runs
 * for a moment between two looks, and the second one would take films that a test made up for gone.
 */
async function lookedThrough(own: Server) {
  const isDone = `SELECT count(*) AS count FROM jobs
    WHERE name = 'look through the libraries' AND NOT is_wanted AND finished_at IS NOT NULL`;
  await expect
    .poll(() => own.change((db) => db.query(isDone).get()), { timeout: 30_000 })
    .toEqual({ count: 1 });
}

/** Films that are only in the database: `film 00000` and on. The next look takes them for gone. */
async function addMany(own: Server, app: Client, count: number) {
  const added = await own.addLibrary(app, "Many");
  if (added.status !== 201) throw new Error(added.data.error);
  await lookedThrough(own);
  own.change((db) => {
    const add = db.prepare(
      `INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
       VALUES (?1, ?2, ?1, ?1, ?1, ?1, 0)`,
    );
    for (let i = 0; i < count; i++) add.run(`film ${String(i).padStart(5, "0")}`, added.data.id);
  });
  return added.data.id;
}

async function detailsOf(app: Client): Promise<LibraryDetails[]> {
  const libraries = await app.listLibraryDetails();
  if (libraries.status !== 200) throw new Error(libraries.data.error);
  return libraries.data;
}

/** A regular user who sees every library there is now. */
async function addRobin(app: Client) {
  const libraries = (await detailsOf(app)).map(({ id }) => id);
  const added = await app.addAccount({ ...ROBIN, role: "regular" });
  if (added.status !== 201) throw new Error(added.data.error);
  const changed = await app.changeAccount(added.data.id, { libraries });
  expect(changed.status).toBeLessThan(300);
  return added.data.id;
}

/** Alex again, in a tab where nobody was: a page that was still open would go away by itself just then. */
async function comeBack(page: Page) {
  await page.goto("about:blank");
  await signIn(page);
}

/** Signs in on the page that is open. */
async function typeSignIn(page: Page, { name, password }: typeof ROBIN) {
  await field(page, "Name").fill(name);
  await field(page, "Password").fill(password);
  await button(page, "Sign in").click();
}

/** Ends every sign-in of theirs but this app's, as they or an admin can from another device. */
async function signOutOthers(app: Client) {
  const devices = (await app.listMyDevices()).data as Device[];
  for (const { id, this_one } of devices) if (!this_one) await app.signOutMyDevice(id);
}

/** Does this with a library, from its menu. */
async function choose(page: Page, library: string, what: string) {
  await button(page, `More for ${library}`).click();
  await button(page, what).click();
}

/** Adds a folder to the form of a library. */
async function addFolder(page: Page, folder: string) {
  await button(page, "Choose a folder").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  await picker.getByRole("textbox").fill(folder);
  await picker.getByRole("textbox").press("Enter");
  await expect(picker).toBeHidden();
}

/** On a slow machine WebKit plays long before it says 4, which is only its guess that it never has to wait. */
const canPlay = (page: Page) =>
  expect
    .poll(() => video(page).evaluate((node: HTMLVideoElement) => node.readyState))
    .toBeGreaterThanOrEqual(3);

const jump = (page: Page, to: number) =>
  video(page).evaluate((node: HTMLVideoElement, to) => void (node.currentTime = to), to);

test("a new server says what to do first, and an admin adds a folder with films", async ({
  page,
  own,
}) => {
  await begin(own, page);
  own.letTimePass();
  await page.goto("/");
  await expect(title(page)).toHaveText("Add your films");
  await expectAccessible(page);
  await button(page, "Add a library").click();
  await expect(field(page, "Name")).toHaveValue("Films");
  await button(page, "Add").click();
  await expect(problem(page)).toHaveText("Choose at least one folder.");

  // The list of folders wants the password first, and then opens by itself.
  await button(page, "Choose a folder").click();
  await field(page, "Password").fill("seven green lamps by the harbour");
  await button(page, "Continue").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  const path = picker.getByRole("textbox");
  await expect(path).toHaveValue("/");
  const inside = join(own.media, "one & two", "deeper");
  mkdirSync(inside, { recursive: true });
  await path.fill("no path");
  await picker.getByRole("button", { name: "Use this folder" }).click();
  await expect(problem(picker)).toContainText("Use the full path of a folder");
  await path.fill(`${own.media}/nothing`);
  await path.press("Enter");
  await expect(problem(picker)).toContainText("There is no such folder on the server");
  await expect(path).toBeFocused();
  // What was wrong with a path isn't said about the next one, nor that there is no folder once there is.
  await picker.locator("ul button").first().click();
  await expect(path).not.toHaveValue(`${own.media}/nothing`);
  await expect(problem(picker)).toHaveCount(0);
  await path.fill(own.media);
  await path.press("Enter");
  await expect(picker).toBeHidden();
  await expect(page.getByText(own.media, { exact: true })).toBeVisible();
  await expect(problem(page)).toHaveCount(0);

  // Through the folders, with the keyboard alone.
  await button(page, `Leave out ${own.media}`).click();
  await expect(button(page, "Choose a folder")).toBeFocused();
  await page.route("**/v1/server-folders", (route) =>
    route.continue({ url: `${own.url}/v1/server-folders?path=${encodeURIComponent(own.media)}` }),
  );
  await page.keyboard.press("Enter");
  await picker.getByRole("button", { name: "one & two" }).focus();
  await page.keyboard.press("Enter");
  await expect(path).toHaveValue(join(own.media, "one & two"));
  await expect(picker.getByRole("button", { name: "Up one folder" })).toBeFocused();
  await picker.getByRole("button", { name: "deeper" }).click();
  await expect(picker.getByText("There are no folders in here.")).toBeVisible();
  await expectAccessible(page);
  await picker.getByRole("button", { name: "Up one folder" }).click();
  await expect(path).toHaveValue(join(own.media, "one & two"));
  await picker.getByRole("button", { name: "Use this folder" }).click();
  await button(page, "Add").click();
  // Without a key the next thing to do is there.
  await expect(title(page)).toHaveText("Libraries");
  await expect(button(page, "Add your key")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Films", exact: true })).toBeVisible();
  await expect(page.getByText(join(own.media, "one & two"))).toBeVisible();

  // The answer says which folder it is about.
  await page.unroute("**/v1/server-folders");
  await button(page, "Add a library").click();
  await field(page, "Name").fill("More films");
  await button(page, "Choose a folder").click();
  await path.fill(inside);
  await path.press("Enter");
  await button(page, "Add").click();
  await expect(problem(page)).toHaveText(
    `This folder is inside or around a folder of another library. ${inside}`,
  );
});

test("a folder that can't be read says so", async ({ page, own }) => {
  await begin(own, page);
  const folder = join(own.media, "closed");
  mkdirSync(folder, { recursive: true });
  chmodSync(folder, 0o000);
  await page.goto("/libraries");
  await button(page, "Add a library").click();
  await button(page, "Choose a folder").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  await picker.getByRole("textbox").fill(folder);
  await picker.getByRole("textbox").press("Enter");
  await expect(problem(picker)).toContainText("The server may not read this folder.");
  chmodSync(folder, 0o700);
});

test("the wall shows every film by name, and leads to it and back to the same place", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    { name: "The Quiet Harbour", year: 1998, poster: PICTURE },
    { name: "a walk by the sea" },
    { name: "Night Train", part: 2 },
    { name: "Night Train", part: 1 },
    { name: "Broken Disc", isBroken: true },
  ]);
  await page.goto("/");
  await expect(films(page)).toHaveText([
    /Broken Disc\s*Damaged/,
    /Night Train\s*Part 1/,
    /Night Train\s*Part 2/,
    /The Quiet Harbour\s*1998/,
    /a walk by the sea/,
  ]);
  // All but the broken one have a picture, at least one from the film.
  const poster = page.locator("li img");
  await expect(poster).toHaveCount(4);
  const width = () => poster.first().evaluate((node: HTMLImageElement) => node.naturalWidth);
  await expect.poll(width).toBe(342);
  await expectAccessible(page);

  await link(page, /Quiet Harbour/).click();
  await expect(page).toHaveURL(`/film/${ids["The Quiet Harbour"]}`);
  await expect(page).toHaveTitle("The Quiet Harbour - Rustfin");
  await expect(title(page)).toHaveText("The Quiet Harbour");
  await expect(page.getByText("The Quiet Harbour (1998).mp4")).toBeVisible();
  await expectAccessible(page);
  await page.goBack();
  await expect(link(page, /Quiet Harbour/)).toBeFocused();

  // A picture that is gone leaves the name.
  await page.route("**/poster/**", (route) => route.fulfill({ status: 404 }));
  await page.reload();
  await expect(films(page)).toHaveCount(5);
  await expect(poster).toHaveCount(0);
});

test("with 10,000 films only a few rows are on the page, and the way back is the same place", async ({
  page,
  own,
}) => {
  test.slow();
  const app = await begin(own, page);
  const other = await own.addLibrary(app, "Another");
  const library = await addMany(own, app, 10_000);
  await page.setViewportSize(PHONE);
  await page.goto("/");
  await expect(films(page).first()).toHaveAttribute("href", "/film/film 00000");
  // All the way down, page after page.
  const end = page.locator('[href="/film/film 09999"]');
  await expect(async () => {
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await expect(end).toBeInViewport({ timeout: 100 });
  }).toPass({ timeout: 60_000, intervals: [100] });
  expect(await page.locator("li").count()).toBeLessThan(120);
  await expect(end.locator("..")).toHaveAttribute("aria-posinset", "10000");
  await expect(end.locator("..")).toHaveAttribute("aria-setsize", "10000");

  // Somewhere in the middle, a film and back, with the browser's button and with the link.
  const middle = page.locator('[href="/film/film 05001"]');
  const topOf = async () => Math.round((await middle.boundingBox())!.y);
  await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight / 2));
  await expect(middle).toBeVisible();
  await middle.evaluate((node) => scrollBy(0, node.getBoundingClientRect().top - 300));
  await expect.poll(async () => Math.abs((await topOf()) - 300)).toBeLessThanOrEqual(1);
  for (const back of [() => page.goBack(), () => link(page, "All films").click()]) {
    await middle.click();
    await expect(title(page)).toHaveText("film 05001");
    await back();
    await expect(middle).toBeFocused();
    await expect.poll(async () => Math.abs((await topOf()) - 300)).toBeLessThanOrEqual(1);
  }

  // Turning the phone keeps the first film in sight where it is.
  const first = await page.evaluate(() => {
    const links = [...document.querySelectorAll("li a")];
    return links.find((node) => node.getBoundingClientRect().bottom > 80)!.getAttribute("href")!;
  });
  await page.setViewportSize({ width: PHONE.height, height: PHONE.width });
  await expect(page.locator(`[href="${first}"]`)).toBeInViewport();
  await page.setViewportSize(PHONE);

  // Films that come before it don't push it away. That a library goes says that something changed.
  await expect(middle).toBeInViewport();
  await page.waitForTimeout(200);
  const before = await topOf();
  own.change((db) => {
    for (let i = 0; i < 9; i++) {
      db.run(
        `INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
         VALUES ('new ${i}', ?, 'a', 'a', 'a', 'new ${i}', 0)`,
        [library],
      );
    }
  });
  expect((await app.removeLibrary((other.data as { id: string }).id)).status).toBe(204);
  await expect(middle.locator("..")).toHaveAttribute("aria-posinset", "5011", { timeout: 60_000 });
  await expect.poll(async () => Math.abs((await topOf()) - before)).toBeLessThanOrEqual(1);
});

test("the search finds a film, stays on the way back, and the last thing typed counts", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await addMany(own, app, 300);
  await page.setViewportSize({ width: 320, height: 568 });
  await page.goto("/");
  const search = page.getByRole("searchbox", { name: "Search films" });
  await expect(films(page).first()).toBeVisible();
  await page.evaluate(() => scrollTo(0, 3_000));
  // Still in reach there.
  await search.fill("299");
  await expect(films(page)).toHaveCount(1);
  await expect(page).toHaveURL("/?search=299");
  expect(await position(page)).toBeLessThan(100);
  await expect(search).toBeFocused();
  await films(page).click();
  await expect(title(page)).toHaveText("film 00299");
  await page.goBack();
  await expect(search).toHaveValue("299");
  await expect(films(page)).toHaveCount(1);

  // An answer that comes late doesn't take the place of a newer one.
  let free = () => {};
  const held = new Promise<void>((resolve) => (free = resolve));
  await page.route("**/v1/titles?*search=slow*", async (route) => {
    await held;
    await route.fulfill({ json: { titles: [], next: null } });
  });
  const asked = page.waitForRequest("**/v1/titles?*search=slow*");
  await search.fill("slow");
  await asked;
  await search.fill("00012");
  // It doesn't close a menu that was opened at once after typing.
  await menu(page).click();
  await expect(films(page)).toHaveText([/film 00012/]);
  await expect(page.locator("nav")).toBeVisible();
  await page.keyboard.press("Escape");
  await button(page, "Clear the search").click();
  await expect(search).toHaveValue("");
  await expect(search).toBeFocused();
  await expect(page).toHaveURL("/");
  await expect(button(page, "Clear the search")).toHaveCount(0);
  await search.fill("00012");
  await expect(films(page)).toHaveText([/film 00012/]);
  const answered = page.waitForResponse("**/v1/titles?*search=slow*");
  free();
  await answered;
  await expect(films(page)).toHaveText([/film 00012/]);

  await search.fill("nothing like it");
  await expect(title(page)).toHaveText("Nothing found");
  await expect(page.getByText("“nothing like it”")).toBeVisible();
  await expectAccessible(page);
  // Nobody reads that there are no films while they are on their way.
  const answer = await hold(page, "**/v1/titles?*");
  await link(page, "Show all films").click();
  await expect(search).toHaveValue("");
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(title(page)).toHaveText("Films");
  answer();
  await expect(link(page, /film 00000/)).toBeVisible();

  // A film that is opened at once after typing stays open.
  await search.pressSequentially("film");
  await link(page, /film 00001/).click();
  await expect(title(page)).toHaveText("film 00001");
  await page.waitForTimeout(500);
  await expect(page).toHaveURL("/film/film%2000001");
});

test("films appear on the wall while the server looks for more", async ({ page, own }, { outputDir }) => {
  // An ffprobe that waits with a file as long as another one named after its size is there.
  mkdirSync(outputDir, { recursive: true });
  symlinkSync(ffmpeg, join(outputDir, "ffmpeg"));
  const slow = `#!/bin/sh
    while [ -e "${outputDir}/wait-$(/usr/bin/stat -Lc %s /dev/stdin)" ]; do /usr/bin/sleep 0.1; done
    exec "${ffmpeg.replace(/ffmpeg$/, "ffprobe")}" "$@"`;
  writeFileSync(join(outputDir, "ffprobe"), slow, { mode: 0o755 });
  own.settings["RUSTFIN_FFMPEG_PATH"] = join(outputDir, "ffmpeg");
  await own.startAgain();
  const app = await begin(own, page);
  const folder = own.makeFilms([{ name: "First", seconds: 8 }, { name: "Second", seconds: 9 }]);
  const waits = ["First", "Second"].map((name) =>
    join(outputDir, `wait-${statSync(join(folder, `${name}.mp4`)).size}`),
  );
  for (const wait of waits) writeFileSync(wait, "");
  await page.goto("/");
  await expect(title(page)).toHaveText("Add your films");
  await app.addLibrary({ name: "Films", kind: "films", folders: [folder] });
  await expect(title(page)).toHaveText("Looking for your films");
  await expect(page.getByText("Files done so far: 0.")).toBeVisible();
  await expectAccessible(page);

  rmSync(waits[0]!);
  await expect(films(page)).toHaveText([/First/]);
  await expect(page.getByText("Files done so far: 1.")).toBeVisible();
  await expectAccessible(page);
  rmSync(waits[1]!);
  await expect(films(page)).toHaveText([/First/, /Second/]);
  await expect(page.getByText("Files done so far")).toHaveCount(0);
});

test("the wall says why there is nothing on it, or that a film can't be reached", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await app.addAccount({ ...ROBIN, role: "regular" });
  await own.addFilms(app, "Films", [{ name: "Harbour" }]);
  const [{ id, folders }] = (await detailsOf(app)) as [LibraryDetails];
  await page.goto("/");
  await expect(films(page)).toHaveText([/Harbour/]);
  // As if its disk is off.
  rmSync(folders[0]!.path, { recursive: true });
  await app.lookThroughLibrary(id);
  await expect(films(page)).toHaveText([/Harbour\s*Not reachable/]);
  await page.getByRole("button", { name: /^Menu/ }).click();
  await expect(link(page, /Libraries/)).toContainText("A folder needs a look");
  await expectAccessible(page);

  await signIn(page, ROBIN);
  await page.reload();
  await expect(title(page)).toHaveText("No films yet");
  await expect(link(page, /librar/i)).toHaveCount(0);
  await expectAccessible(page);

  await page.route("**/v1/titles*", (route) => route.abort());
  await page.reload();
  await expect(title(page)).toHaveText("Your films didn't load");
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await expectAccessible(page);
  await page.unroute("**/v1/titles*");
  await button(page, "Try again").click();
  await expect(title(page)).toHaveText("No films yet");
});

test("an admin without films can ask again when the libraries didn't load", async ({ page, own }) => {
  await begin(own, page);
  await page.route("**/v1/libraries/details", (route) => route.abort());
  await page.goto("/");
  await expect(title(page)).toHaveText("Your films didn't load");
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await page.unroute("**/v1/libraries/details");
  await button(page, "Try again").click();
  await expect(title(page)).toHaveText("Add your films");
});

test("nobody sees the films of whoever was here before", async ({ page, own }) => {
  const app = await begin(own, page);
  await app.addAccount({ ...ROBIN, role: "regular" });
  await own.addFilms(app, "Films", [{ name: "Not for Robin" }]);
  await page.goto("/");
  await expect(films(page)).toHaveCount(1);
  // Behind this tab, where the server tells it nothing.
  const other = await page.context().newPage();
  await other.addInitScript(() => Object.defineProperty(document, "hidden", { value: true }));
  await other.goto("/");
  await expect(films(other)).toHaveCount(1);
  await menu(page).click();
  await button(page, "Sign out").click();
  await expect(other.getByText("Not for Robin")).toHaveCount(0);
  await field(page, "Name").fill(ROBIN.name);
  await field(page, "Password").fill(ROBIN.password);
  // Even before the server answers.
  await page.route("**/v1/titles*", () => {});
  await button(page, "Sign in").click();
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(page.getByText("Not for Robin")).toHaveCount(0);
});

for (const where of ["film", "play"]) {
  test(`whoever signs in after someone left the /${where} page never reads the film's name`, async ({
    page,
    own,
  }) => {
    await noteAnswers(page);
    const app = await begin(own, page);
    await app.addAccount({ ...ROBIN, role: "regular" });
    const ids = await own.addFilms(app, "Films", [{ name: "Not for Robin", year: 1998, seconds: 20 }]);
    const id = ids["Not for Robin"]!;
    // A page of the wall that is still on its way when alex is gone.
    let isLate = false;
    const free: (() => void)[] = [];
    await page.route("**/v1/titles?*", async (route) => {
      const answer = await route.fetch();
      if (!isLate) return route.fulfill({ response: answer });
      await new Promise<void>((resolve) => free.push(resolve));
      // Either its films, or that alex isn't signed in: that is no news about robin.
      const refusal = { status: 401, json: { error: "unauthorized", message: "Sign in first." } };
      await route.fulfill(where === "film" ? { response: answer } : refusal);
    });
    await page.goto("/");
    await expect(films(page)).toHaveCount(1);
    isLate = true;
    const { data } = await own.addLibrary(app, "Other");
    await app.removeLibrary((data as { id: string }).id);
    await expect.poll(() => free.length, { timeout: 15_000 }).toBeGreaterThan(0);
    await link(page, /Not for Robin/).click();
    if (where === "play") {
      await link(page, "Play").click();
      await canPlay(page);
    }
    await expect(page).toHaveTitle("Not for Robin - Rustfin");

    // Alex's sign-in ends, and the page hears of it.
    await signOutOthers(app);
    await expect(title(page)).toHaveText("Sign in", { timeout: 15_000 });
    // Everything that is said from here on, also for a moment.
    await page.evaluate(() => {
      const said: string[] = [];
      Object.assign(window, { said });
      new MutationObserver(() => said.push(document.documentElement.outerHTML)).observe(document, {
        subtree: true,
        childList: true,
        attributes: true,
        characterData: true,
      });
    });
    // Robin's own answers come at once, and alex's after them.
    isLate = false;
    await typeSignIn(page, ROBIN);
    await expect(title(page)).toHaveText("No films yet");
    const asked: string[] = [];
    page.on("request", (request) => asked.push(new URL(request.url()).pathname));
    await dealtWith(page, "/v1/titles", () => free.forEach((go) => go()), free.length);
    await expect(title(page)).toHaveText("No films yet");
    await expect(page).toHaveURL("/");
    // Robin isn't asked to sign in again.
    expect(asked).not.toContain("/v1/setup");
    const said = await page.evaluate(() => (window as unknown as { said: string[] }).said);
    expect(said.length).toBeGreaterThan(0);
    expect(said.filter((html) => html.includes("Not for Robin"))).toEqual([]);
  });
}

test("whoever signs in next starts on the wall, and the same person where they were", async ({
  page,
  own,
}) => {
  test.slow();
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }, { name: "Meadow" }]);
  // Robin may see both.
  await addRobin(app);
  const started: string[] = [];
  page.on("request", (request) => {
    if (request.url().endsWith("/v1/me/playback") && request.method() === "POST") started.push("");
  });
  const play = `/play/${ids["Harbour"]}`;
  for (const address of [play, "/?search=harb"]) {
    for (const who of [ROBIN, ALEX]) {
      await comeBack(page);
      await page.goto(address);
      if (address === play) await canPlay(page);
      else await expect(films(page)).toHaveCount(1);
      await signOutOthers(app);
      await expect(title(page)).toHaveText("Sign in", { timeout: 15_000 });
      started.length = 0;
      // The page has forgotten who was there.
      await page.reload();
      await typeSignIn(page, who);
      await expect(page).toHaveURL(who === ALEX ? address : "/");
      if (who === ROBIN) {
        await expect(films(page)).toHaveCount(2);
        expect(started).toEqual([]);
        await expect(page.getByRole("searchbox")).toHaveValue("");
      } else if (address === play) await canPlay(page);
    }
  }

  // Alex signs out on a film's page. Going back from there asks who is there first.
  await page.goto(`/film/${ids["Harbour"]}`);
  await menu(page).click();
  await button(page, "Sign out").click();
  await expect(title(page)).toHaveText("Sign in");
  await dealtWith(page, "/v1/me", () => void page.goBack());
  await expect(title(page)).toHaveText("Sign in");
  await typeSignIn(page, ROBIN);
  await expect(page).toHaveURL("/");
  await expect(films(page)).toHaveCount(2);

  // In another tab, which has the same cookie.
  await page.goto(play);
  await canPlay(page);
  started.length = 0;
  await signIn(page);
  await own.startAgain();
  await expect(page).toHaveURL("/", { timeout: 15_000 });
  await expect(films(page)).toHaveCount(2);
  expect(started).toEqual([]);
});

test("a question for the password is only for whoever asked for something that needs it", async ({
  page,
  own,
}) => {
  await noteAnswers(page);
  const app = await begin(own, page);
  await app.addAccount({ ...ROBIN, role: "regular" });
  const SAM = { name: "sam", password: "nine quiet boats near the old pier" };
  expect((await app.addAccount({ ...SAM, role: "admin" })).status).toBe(201);
  const robin = (await app.listAccounts()).data as { id: string; name: string }[];
  const switchOff = `/v1/accounts/${robin.find(({ name }) => name === "robin")!.id}/switch-off`;
  const sent: string[] = [];
  page.on("request", (request) => request.url().endsWith(switchOff) && sent.push(switchOff));
  const leave = async () => {
    await signOutOthers(app);
    await expect(title(page)).toHaveText("Sign in", { timeout: 15_000 });
  };
  const holdOnce = async (address: string) => {
    let free = () => {};
    const held = new Promise<void>((resolve) => (free = resolve));
    const isHeld = page.waitForRequest(`**${address}`);
    await page.route(
      `**${address}`,
      async (route) => {
        const answer = await route.fetch();
        await held;
        await route.fulfill({ response: answer });
      },
      { times: 1 },
    );
    return { free, isHeld };
  };

  // The server wants alex's password, and says so when sam is there.
  const question = await holdOnce(switchOff);
  await page.goto("/account");
  own.letTimePass();
  await button(page, "Switch off robin").click();
  await question.isHeld;
  await leave();
  await typeSignIn(page, SAM);
  await expect(page).toHaveURL("/");
  await expect(title(page)).toHaveText("Add your films");
  await dealtWith(page, switchOff, question.free);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(sent).toHaveLength(1);

  // Alex typed it, and the answer comes while sam is asked for theirs.
  const confirm = "/v1/me/confirm";
  const typed = await holdOnce(confirm);
  await comeBack(page);
  await page.goto("/account");
  own.letTimePass();
  await button(page, "Switch off robin").click();
  await field(page, "Password").fill(ALEX.password);
  await button(page, "Continue").click();
  await typed.isHeld;
  await leave();
  await typeSignIn(page, SAM);
  await menu(page).click();
  await link(page, "Account").click();
  own.letTimePass();
  await button(page, "Switch off robin").click();
  await expect(page.getByRole("dialog")).toBeVisible();
  sent.length = 0;
  await dealtWith(page, confirm, typed.free);
  await expect(page.getByRole("dialog")).toBeVisible();
  expect(sent).toEqual([]);
});

test("the page starts over when it hears that someone else is here", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Not for Robin" }]);
  await page.goto("/");
  await expect(films(page)).toHaveCount(1);
  await page.evaluate(() => Object.assign(window, { isOld: true }));
  // What the page asks once the server is back. In between someone else signed in, in another tab.
  await page.route(
    "**/v1/me",
    async (route) => {
      const me = await (await route.fetch()).json();
      await route.fulfill({ json: { ...me, account: { ...me.account, id: "other" } } });
    },
    { times: 1 },
  );
  await own.startAgain();
  await expect.poll(() => page.evaluate(() => "isOld" in window), { timeout: 15_000 }).toBe(false);
  await expect(films(page)).toHaveCount(1);
});

test("a film that someone may not see any more goes, whatever answer comes last", async ({
  page,
  own,
}) => {
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", age: 12 }, { name: "Meadow", age: 6 }]);
  const robin = await addRobin(app);
  await signIn(page, ROBIN);
  await page.goto("/");
  await expect(films(page)).toHaveCount(2);
  const libraries = (await detailsOf(app)).map(({ id }) => id);
  const allowed = (rating_cap: number) =>
    app.changeAccount(robin, { libraries, rating_cap });
  expect((await allowed(6)).status).toBeLessThan(300);
  await expect(films(page)).toHaveText([/Meadow/], { timeout: 15_000 });

  // On the film's page: the answer from before the change comes after the one from after it.
  expect((await allowed(12)).status).toBeLessThan(300);
  let count = 0;
  let free = () => {};
  const held = new Promise<void>((resolve) => (free = resolve));
  await page.route(`**/v1/titles/${ids["Harbour"]}`, async (route) => {
    const isFirst = count++ === 0;
    const answer = await route.fetch();
    if (isFirst) await held;
    await route.fulfill({ response: answer });
  });
  const asked = page.waitForRequest(`**/v1/titles/${ids["Harbour"]}`);
  await page.goto(`/film/${ids["Harbour"]}`);
  await asked;
  await expect.poll(() => count).toBe(1);
  expect((await allowed(6)).status).toBeLessThan(300);
  await expect(title(page)).toHaveText("No such film", { timeout: 15_000 });
  await dealtWith(page, `/v1/titles/${ids["Harbour"]}`, free);
  await expect(title(page)).toHaveText("No such film");

  // The wall still has its name from before the change. The playing page doesn't use that.
  expect((await allowed(12)).status).toBeLessThan(300);
  await link(page, "All films").click();
  await expect(films(page)).toHaveCount(2, { timeout: 15_000 });
  await link(page, /Harbour/).click();
  await link(page, "Play").click();
  await expect(page).toHaveURL(/\/play\//);
  await page.goBack();
  await expect(link(page, "Play")).toBeVisible();
  expect((await allowed(6)).status).toBeLessThan(300);
  await page.goForward();
  await expect(problem(page)).toContainText("There is no such title");
  await expect(page).toHaveTitle("Films - Rustfin");
});

test("what someone may not see any more goes at once, also when the server is slow or fails", async ({
  page,
  own,
}) => {
  test.slow();
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    { name: "Harbour", age: 12, seconds: 60 },
    { name: "Meadow", age: 6 },
  ]);
  const robin = await addRobin(app);
  await signIn(page, ROBIN);
  const libraries = (await detailsOf(app)).map(({ id }) => id);
  const allow = async (change: { rating_cap: number } | { libraries: string[] }) =>
    expect((await app.changeAccount(robin, change)).status).toBe(200);
  /** Does this, and waits until the page has heard what they may see now. */
  const heard = async (work: () => Promise<unknown>) => {
    const answer = page.waitForResponse((answer) => answer.url().endsWith("/v1/me") && answer.ok());
    await work();
    await (await answer).finished();
  };

  // On the page of another film. The way back shows nothing until the new list is there. The first time the
  // server doesn't even say who they are.
  await allow({ rating_cap: 12 });
  await page.goto("/");
  await expect(films(page)).toHaveCount(2);
  await link(page, /Meadow/).click();
  await expect(link(page, "Play")).toBeVisible();
  await page.route("**/v1/me", (route) => route.abort(), { times: 1 });
  await heard(() => allow({ rating_cap: 6 }));
  const free = await hold(page, "**/v1/titles?*");
  await link(page, "All films").click();
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(link(page, /Harbour/)).toHaveCount(0);
  free();
  await expect(films(page)).toHaveText([/Meadow/]);
  await page.unroute("**/v1/titles?*");

  // On its own page, and then without its library.
  const lose = [() => allow({ rating_cap: 6 }), () => allow({ libraries: [] })];
  for (const less of lose) {
    await allow({ rating_cap: 12 });
    await page.goto(`/film/${ids["Harbour"]}`);
    await expect(title(page)).toHaveText("Harbour");
    await page.route("**/v1/titles/*", (route) => route.abort());
    await heard(less);
    await expect(title(page)).toHaveText("This film didn't load");
    await expect(page).not.toHaveTitle(/Harbour/);
    await page.unroute("**/v1/titles/*");
  }
  await allow({ libraries });

  // While it plays, and the browser has all of it already. The first question about the film gets no answer.
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await page.route("**/v1/titles/*", (route) => route.abort());
  await allow({ rating_cap: 6 });
  await expect(page).toHaveTitle("Films - Rustfin");
  await page.unroute("**/v1/titles/*");
  await expect(problem(page)).toContainText("You can't watch this film any more.", {
    timeout: 15_000,
  });
  await expect(page).toHaveTitle("Films - Rustfin");

  // More rights take nothing away, not even for a moment. The page that is open asks for its film again, once.
  await allow({ rating_cap: 12 });
  await page.goto("/");
  await expect(films(page)).toHaveCount(2);
  // The page can be there before it asks.
  const first = page.waitForResponse((answer) => answer.url().endsWith(ids["Meadow"]!));
  await link(page, /Meadow/).click();
  await first;
  const asked = { film: 0, me: 0 };
  page.on("request", (request) => {
    if (request.url().endsWith(ids["Meadow"]!)) asked.film += 1;
    if (request.url().endsWith("/v1/me")) asked.me += 1;
  });
  await dealtWith(page, "/v1/me", () => void allow({ rating_cap: 16 }));
  await hold(page, "**/v1/titles?*");
  await link(page, "All films").click();
  await expect(films(page)).toHaveCount(2);
  // Both once each time that it hears something, which can be twice when the machine is busy.
  expect(asked.film).toBe(asked.me);
});

test("another film at the same kind of address is another page", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    { name: "Harbour", seconds: 60 },
    { name: "Meadow", seconds: 60 },
  ]);
  const playing = async () => {
    const all = (await app.listPlayback()).data as { title_id: string }[];
    return all.map(({ title_id }) => title_id);
  };
  /** As a link on the page itself would. */
  const go = (address: string) =>
    page.evaluate((address) => {
      const link = Object.assign(document.createElement("a"), { href: address });
      document.body.append(link);
      link.click();
      link.remove();
    }, address);
  await page.goto(`/film/${ids["Harbour"]}`);
  await expect(title(page)).toHaveText("Harbour");
  await go(`/film/${ids["Meadow"]}`);
  await expect(title(page)).toHaveText("Meadow");
  await expect(link(page, "Play")).toHaveAttribute("href", `/play/${ids["Meadow"]}`);
  await page.goBack();
  await expect(title(page)).toHaveText("Harbour");

  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await expect.poll(playing).toEqual([ids["Harbour"]]);
  await go(`/play/${ids["Meadow"]}`);
  await expect(page).toHaveTitle("Meadow - Rustfin");
  await expect.poll(playing).toEqual([ids["Meadow"]]);
  await canPlay(page);
});

test("a film says what it is, or why it doesn't play, to an admin and to others", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    {
      name: "The Quiet Harbour",
      year: 1998,
      age: 12,
      seconds: 90,
      description: "A boat comes back without its crew.",
      poster: PICTURE,
      backdrop: "color=white",
    },
  ]);
  await addRobin(app);
  const address = `/film/${ids["The Quiet Harbour"]}`;
  for (const size of [PHONE, COMPUTER]) {
    await page.setViewportSize(size);
    await page.goto(address);
    await expect(page.getByText("1998", { exact: true })).toBeVisible();
    await expect(page.getByText("2 min")).toBeVisible();
    await expect(page.getByText("Age 12 and up")).toBeVisible();
    await expect(page.getByText("A boat comes back")).toBeVisible();
    await expect(link(page, "Play")).toHaveAttribute(
      "href",
      `/play/${ids["The Quiet Harbour"]}`,
    );
    await expectAccessible(page);
  }

  let state = "needs_ffmpeg";
  await page.route(`**/v1/titles/${ids["The Quiet Harbour"]}`, async (route) => {
    const film = await (await route.fetch()).json();
    await route.fulfill({ json: { ...film, can_play: state } });
  });
  const reads = async (text: string) => {
    await page.goto(address);
    await expect(page.getByText(text)).toBeVisible();
    await expect(link(page, "Play")).toHaveCount(0);
  };
  await reads("Install FFmpeg 7.1 or newer");
  state = "offline";
  await reads("you have to confirm the folder on the page Libraries.");
  state = "broken";
  await reads("It may be damaged");
  await signIn(page, ROBIN);
  state = "needs_ffmpeg";
  await reads("Ask an admin about it.");
  await expect(page.getByText(".mp4")).toHaveCount(0);
  state = "offline";
  await reads("Play comes back by itself when the film does.");
  await expectAccessible(page);

  await page.goto("/film/nothing");
  await expect(title(page)).toHaveText("No such film");
  await expectAccessible(page);
});

test("a film plays as it is, jumps, and is stopped when someone leaves", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  const playing = async () => (await app.listPlayback()).data as unknown[];
  await page.goto("/");
  await link(page, /Harbour/).click();
  await link(page, "Play").click();
  await expect(page).toHaveTitle("Harbour - Rustfin");
  await expect.poll(() => now(page)).toBeGreaterThan(0.5);
  expect(await playing()).toHaveLength(1);
  await expect(page.getByRole("button", { name: "Why is it converted?" })).toHaveCount(0);

  // The way back goes away with the controls, and comes back with them.
  const back = link(page, "Back");
  await expect(back).toHaveCSS("opacity", "1");
  await expect(page.locator(".bar")).toHaveCSS("opacity", "0", { timeout: 10_000 });
  await page.mouse.move(200, 200);
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");

  // The same keys everywhere.
  await video(page).focus();
  await page.keyboard.press(" ");
  await expect(video(page)).toHaveJSProperty("paused", true);
  await expectAccessible(page);
  // To the player's own buttons and back.
  await page.keyboard.press("Tab");
  await page.keyboard.press("Shift+Tab");
  const before = await now(page);
  // Not a moment more: a browser's own keys would jump by a part of the film.
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => now(page)).toBeCloseTo(before + 10, 2);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect.poll(() => now(page)).toBeCloseTo(before, 2);
  await page.keyboard.press("m");
  await expect(video(page)).toHaveJSProperty("muted", true);
  await page.keyboard.press("m");
  await expect(video(page)).toHaveJSProperty("muted", false);

  await video(page).evaluate((node: HTMLVideoElement) => void (node.currentTime = 45));
  await page.keyboard.press(" ");
  await expect.poll(() => now(page)).toBeGreaterThan(45.3);
  await expect(page.locator(".bar")).toHaveCSS("opacity", "0", { timeout: 10_000 });
  await page.keyboard.press("m");
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  // The film has the whole window, and the way back is over it.
  const { width, height } = page.viewportSize()!;
  expect(await video(page).boundingBox()).toEqual({ x: 0, y: 0, width, height });
  await back.click();
  await expect(link(page, "Play")).toBeFocused();
  await expect.poll(playing).toEqual([]);

  // Going back from there leads to the wall, and starts nothing again.
  await page.goBack();
  await expect(films(page)).toHaveCount(1);
  await expect(page).toHaveURL("/");

  // Also when the tab goes to another page.
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await expect.poll(playing).toHaveLength(1);
  // Without the film's page before it, the way there takes the place of this one.
  await back.click();
  await expect(title(page)).toHaveText("Harbour");
  await expect.poll(playing).toEqual([]);
  await page.goBack();
  await expect(films(page)).toHaveCount(1);

  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await expect.poll(playing).toHaveLength(1);
  await page.goto("about:blank");
  await expect.poll(playing).toEqual([]);
});

test("every way back leads to where someone was, with what they searched for", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }, { name: "Meadow" }]);
  await page.goto("/?search=harb");
  await films(page).click();
  await link(page, "All films").click();
  await expect(page).toHaveURL("/?search=harb");
  await expect(films(page)).toBeFocused();
  // Also when the menu led to the whole wall in between.
  await films(page).click();
  const toWall = page.locator("nav").getByRole("link", { name: "Films" });
  await menu(page).click();
  await toWall.click();
  await expect(films(page)).toHaveCount(2);
  await page.goBack();
  await link(page, "All films").click();
  await expect(page).toHaveURL("/?search=harb");
  await expect(films(page)).toHaveCount(1);
  // From the wall itself nothing takes the menu away but the menu. It doesn't keep the focus either.
  await menu(page).click();
  await toWall.click();
  await expect(page).toHaveURL("/");
  await expect(page.locator("nav")).toBeHidden();
  await expect(menu(page)).not.toBeFocused();
  await page.goBack();
  await expect(films(page)).toHaveCount(1);
  await films(page).click();
  await link(page, "Play").click();
  await canPlay(page);
  // Here, because Firefox only allows it as long as no other tab was opened, which the check for accessibility does.
  await video(page).focus();
  const isFull = () => page.evaluate(() => document.fullscreenElement?.tagName);
  await page.keyboard.press("f");
  await expect.poll(isFull).toBe("VIDEO");
  await page.keyboard.press("f");
  await expect.poll(isFull).toBeUndefined();
  await link(page, "Back").click();
  await expect(link(page, "Play")).toBeFocused();
  await link(page, "All films").click();
  await expect(page).toHaveURL("/?search=harb");
  await expect(page.getByRole("searchbox")).toHaveValue("harb");
  await page.goForward();
  await link(page, "All films").click();
  await expect(page).toHaveURL("/?search=harb");
  // Without the wall before it, there is only the link.
  await films(page).click();
  await expect(link(page, "Play")).toBeVisible();
  await page.reload();
  await link(page, "All films").click();
  await expect(page).toHaveURL("/");
  await expect(films(page)).toHaveCount(2);
});

test("a pass that ended is renewed without a word, or the page says why it can't go on", async ({
  page,
  own,
}) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  /** Makes the browser ask the server again: it may have all of so small a film already. */
  const forget = () =>
    video(page).evaluate((node: HTMLVideoElement) => {
      node.src = `${node.src.split("?")[0]}?${Date.now()}`;
    });
  await jump(page, 20);
  await expect.poll(() => now(page)).toBeGreaterThan(20.2);
  await video(page).evaluate((node: HTMLVideoElement) => node.pause());

  const renewed = page.waitForResponse("**/pass");
  own.change((db) => db.run("UPDATE playbacks SET pass_made_at = 0"));
  await forget();
  expect((await renewed).status()).toBe(200);
  await canPlay(page);
  expect(await now(page)).toBeGreaterThan(20);
  expect(await now(page)).toBeLessThan(21);

  // The film's disk goes away, and comes back.
  const title_id = ids["Harbour"]!;
  own.change((db) => db.run("UPDATE titles SET missing_since = 1 WHERE id = ?", [title_id]));
  await forget();
  await expect(problem(page)).toHaveText(
    "The server can't reach this film right now. Its disk may be off.",
  );
  await expect(button(page, "Try again")).toBeFocused();
  await expectAccessible(page);
  own.change((db) => db.run("UPDATE titles SET missing_since = NULL WHERE id = ?", [title_id]));
  await button(page, "Try again").click();
  await canPlay(page);
  expect(await now(page)).toBeGreaterThan(20);

  const [playback] = (await app.listPlayback()).data as { id: string }[];
  await app.stopAnyPlayback(playback!.id);
  await forget();
  await expect(problem(page)).toHaveText("An admin stopped this film.");
  await button(page, "Go on from here").click();
  await canPlay(page);
  expect(await now(page)).toBeGreaterThan(20);

  // The server says that all is well, and the player still fails: once more, and then it says so.
  await page.route("**/s/*/video*", (route) => route.abort());
  await forget();
  await expect(problem(page)).toHaveText(
    "The player can't go on. Check your connection, then try again.",
    { timeout: 20_000 },
  );
  await page.unroute("**/s/*/video*");
  await button(page, "Try again").click();
  await canPlay(page);

  // The same when the connection was gone for the server's answer too.
  await page.route("**/s/*/video*", (route) => route.abort());
  await page.route("**/v1/me/playback/*", (route) => route.abort());
  await forget();
  await expect(button(page, "Try again")).toBeFocused();
  await page.unroute("**/s/*/video*");
  await page.unroute("**/v1/me/playback/*");
  await button(page, "Try again").click();
  await canPlay(page);
});

test("a film that can't start says why, and leads back", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    { name: "Harbour" },
    { name: "Broken", isBroken: true },
  ]);
  await page.goto(`/play/${ids["Broken"]}`);
  await expect(problem(page)).toContainText("The file of this film is damaged");
  await expect(button(page, "Try again")).toHaveCount(0);
  await expect(link(page, "Back")).toHaveCount(1);
  await expect(link(page, "Back")).toBeFocused();
  await expectAccessible(page);

  const message = "The server converts as many films as it can right now. Try again in a while.";
  await page.route("**/v1/me/playback", (route) =>
    route.fulfill({ status: 409, json: { error: "too_many_conversions", message } }),
  );
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(problem(page)).toHaveText(message);
  await page.unroute("**/v1/me/playback");
  await button(page, "Try again").click();
  await canPlay(page);
});

/**
 * A film that no browser gets as it is: HEVC with AC-3 in an MKV. The picture is eight stripes, white for the
 * ones of the second it belongs to as a binary number, the lowest on the left.
 */
function filmToConvert(folder: string, seconds: number) {
  mkdirSync(folder, { recursive: true });
  const path = join(folder, "clock.mkv");
  const clock = "geq=lum='if(mod(floor(T/pow(2,floor(X/20))),2),235,16)':cb=128:cr=128";
  runFfmpeg(
    ...["-f", "lavfi", "-i", `color=s=160x90:r=10:d=${seconds},format=yuv420p,${clock}`],
    ...["-f", "lavfi", "-i", `sine=d=${seconds}`],
    ...["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=error"],
    ...["-c:a", "ac3", "-ac", "2", path],
  );
  return path;
}

/** The second that is in the picture right now, and the one that the player says. */
const seconds = (page: Page) =>
  video(page).evaluate((node: HTMLVideoElement) => {
    const canvas = document.createElement("canvas");
    [canvas.width, canvas.height] = [160, 90];
    const context = canvas.getContext("2d")!;
    context.drawImage(node, 0, 0, 160, 90);
    const isWhite = (stripe: number) => context.getImageData(20 * stripe + 10, 45, 1, 1).data[1]! > 128;
    const stripes = [0, 1, 2, 3, 4, 5, 6, 7];
    const shown = stripes.reduce((sum, stripe) => sum + (isWhite(stripe) ? 2 ** stripe : 0), 0);
    return node.seeking || node.readyState < 2 ? undefined : [shown, Math.floor(node.currentTime)];
  });

test("a film that has to be converted plays, and lands on the right second after far jumps", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const film = { name: "Harbour", file: filmToConvert(outputDir, 240) };
  const ids = await own.addFilms(app, "Films", [film]);
  await page.goto(`/play/${ids["Harbour"]}`);
  // By itself, from the start.
  await expect.poll(() => now(page), { timeout: 30_000 }).toBeGreaterThan(1);
  expect(await now(page)).toBeLessThan(30);
  expect(Math.round(await video(page).evaluate((node: HTMLVideoElement) => node.duration))).toBe(240);

  await video(page).evaluate((node: HTMLVideoElement) => node.pause());
  // Forward and back, further than the server has converted or still keeps.
  for (const to of [200, 10, 130, 131, 60]) {
    await jump(page, to + 0.5);
    await expect.poll(() => seconds(page), { timeout: 30_000 }).toEqual([to, to]);
  }
  await video(page).evaluate((node: HTMLVideoElement) => void node.play());
  await expect.poll(() => now(page), { timeout: 30_000 }).toBeGreaterThan(62);
  await video(page).evaluate((node: HTMLVideoElement) => node.pause());
  const [shown, at] = (await seconds(page))!;
  expect(Math.abs(shown! - at!)).toBeLessThanOrEqual(1);

  await button(page, "Why is it converted?").click();
  await expect(page.locator(".why li")).toHaveText([/HEVC/, /Dolby Digital/, /MKV/]);
  // The bar comes back in a moment, and until then the check takes the words for faint.
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  await expectAccessible(page);
});

test("above the limit of conversions the page says so, and an admin's stop is said too", async ({
  page,
  own,
  browser,
}, { outputDir }) => {
  test.slow();
  own.settings["RUSTFIN_PLAYBACK__CONVERSIONS"] = "1";
  await own.startAgain();
  const app = await begin(own, page);
  const film = { name: "Harbour", file: filmToConvert(outputDir, 240) };
  const ids = await own.addFilms(app, "Films", [film]);
  await addRobin(app);
  const other = await otherPage(browser, own);
  await signIn(other, ROBIN);
  await other.goto(`/play/${ids["Harbour"]}`);
  await expect.poll(() => now(other), { timeout: 30_000 }).toBeGreaterThan(0.5);

  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(problem(page)).toHaveText(
    "This film has to be converted to play here, and the server is converting as many as it can at once. Try again when someone else has stopped.",
  );
  await expectAccessible(page);
  await button(page, "Try again").click();
  await expect(problem(page)).toContainText("as many as it can");

  // Robin's player hears of it at the next part that it needs.
  const refused: string[] = [];
  other.on("response", (answer) => answer.status() === 404 && refused.push(answer.url()));
  const [playback] = (await app.listPlayback()).data as { id: string }[];
  await app.stopAnyPlayback(playback!.id);
  await jump(other, 200);
  await expect(problem(other)).toHaveText("An admin stopped this film.", { timeout: 30_000 });
  // And doesn't go on asking for it first.
  expect(refused).toHaveLength(1);

  await button(page, "Try again").click();
  await expect.poll(() => now(page), { timeout: 30_000 }).toBeGreaterThan(0.5);
  await expect(problem(page)).toHaveCount(0);
  await other.close();
});

/** Answers as if this film was converted, with a playlist of the test's own at `/s/test/`. */
async function pretendToConvert(page: Page) {
  await page.route("**/v1/me/playback", async (route) => {
    const pass = (await (await route.fetch()).json()) as PlaybackPass;
    const converted = { address: "/s/test/index.m3u8", kind: "hls", way: "both" };
    await route.fulfill({ status: 201, json: { ...pass, ...converted } });
  });
}

test("nothing plays after someone has left, whatever comes back late", async ({ page, own }) => {
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  const asked: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith("/s/")) asked.push(pathname);
  });

  // While the new pass is on its way.
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  let free = () => {};
  const held = new Promise<void>((resolve) => (free = resolve));
  await page.route("**/v1/me/playback/*/pass", async (route) => {
    const answer = await route.fetch();
    await held;
    await route.fulfill({ response: answer });
  });
  own.change((db) => db.run("UPDATE playbacks SET pass_made_at = 0"));
  const renewing = page.waitForRequest("**/pass");
  await video(page).evaluate((node: HTMLVideoElement) => {
    node.src = `${node.src}?again`;
  });
  const address = new URL((await renewing).url()).pathname;
  await link(page, "Back").first().click();
  await expect(link(page, "Play")).toBeVisible();
  asked.length = 0;
  await dealtWith(page, address, free);
  expect(asked).toEqual([]);
  await expect.poll(async () => (await app.listPlayback()).data).toEqual([]);

  // While the script that plays converted films is.
  await pretendToConvert(page);
  let isHeld = false;
  const scripts: string[] = [];
  let go = () => {};
  const loading = new Promise<void>((resolve) => (go = resolve));
  await page.route("**/*.js", async (route) => {
    if (isHeld) {
      scripts.push(route.request().url());
      await loading;
    }
    await route.continue();
  });
  page.on("response", (answer) => {
    if (answer.url().endsWith("/v1/me/playback")) isHeld = true;
  });
  await link(page, "Play").click();
  await expect.poll(() => scripts.length).toBeGreaterThan(0);
  await expect(page.getByText("Converting the first part.")).toBeVisible();
  await link(page, "Back").first().click();
  await expect(link(page, "Play")).toBeVisible();
  go();
  // The page gets them before this does, because it asked first.
  await page.evaluate(async (scripts) => {
    await Promise.all(scripts.map((script) => import(script)));
    await new Promise((resolve) => setTimeout(resolve));
  }, scripts);
  expect(asked).toEqual([]);
});

test("without the script that plays converted films the page says so, and can try again", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await pretendToConvert(page);
  let isBroken = false;
  page.on("response", (answer) => {
    if (answer.url().endsWith("/v1/me/playback")) isBroken = true;
  });
  await page.route("**/*.js", (route) =>
    isBroken
      ? route.fulfill({ contentType: "text/javascript", body: 'throw new Error("cut off")' })
      : route.continue(),
  );
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(problem(page)).toHaveText(
    "The player can't go on. Check your connection, then try again.",
  );
  await expect.poll(async () => (await app.listPlayback()).data).toEqual([]);
  await page.unroute("**/*.js");
  await page.unroute("**/v1/me/playback");
  await button(page, "Try again").click();
  await canPlay(page);
});

test("when a part can't be converted right now the page says why, and can try again", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await pretendToConvert(page);
  const parts = ["#EXTINF:4,", "0.ts", "#EXTINF:4,", "1.ts", "#EXT-X-ENDLIST"];
  const body = ["#EXTM3U", "#EXT-X-VERSION:3", "#EXT-X-TARGETDURATION:4", ...parts].join("\n");
  await page.route("**/s/test/index.m3u8", (route) =>
    route.fulfill({ contentType: "application/vnd.apple.mpegurl", body }),
  );
  let error = "too_many_conversions";
  await page.route("**/s/test/*.ts", (route) =>
    route.fulfill({ status: 409, json: { error, message: "" } }),
  );
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(problem(page)).toHaveText(
    "Too many films are being converted right now. Try again when someone else has stopped.",
  );
  await expect(button(page, "Try again")).toBeFocused();
  await expectAccessible(page);
  // The pass still works, and is asked for again.
  expect((await app.listPlayback()).data).toHaveLength(1);
  error = "disk_full";
  await button(page, "Try again").click();
  await expect(problem(page)).toContainText("because its disk is full");

  // A player that plays this by itself, as an iPhone's does, never says why.
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "vendor", { value: "Apple Computer, Inc." });
    HTMLMediaElement.prototype.canPlayType = () => "maybe";
  });
  await page.route("**/s/test/index.m3u8", (route) =>
    route.fulfill({ status: 409, json: { error, message: "" } }),
  );
  await page.reload();
  await expect(problem(page)).toContainText("Too many films may be converted right now, or");
  // The server does, when it is asked.
  await page.route("**/v1/me/playback/*", async (route) => {
    if (route.request().method() !== "GET") return route.continue();
    await route.fulfill({
      json: { ...(await (await route.fetch()).json()), refused: "disk_full" },
    });
  });
  await button(page, "Try again").click();
  await expect(problem(page)).toContainText("because its disk is full");
});

test("a conversion that can't go on says why", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  // The server can't be brought to these: a disk that fills up, and FFmpeg failing in the middle of a film.
  let ended = "conversion_failed";
  const reasons = ["The picture is HEVC.", "The sound is DTS."];
  await page.route("**/v1/me/playback", async (route) => {
    const pass = (await (await route.fetch()).json()) as PlaybackPass;
    await route.fulfill({
      status: 201,
      json: {
        ...pass,
        address: "/s/test/index.m3u8",
        kind: "hls",
        way: "both",
        // The API doesn't promise that a code comes only once.
        reasons: reasons.map((message) => ({ code: "picture_format", message })),
      },
    });
  });
  await page.route("**/v1/me/playback/*", async (route) => {
    if (route.request().method() !== "GET") return route.continue();
    await route.fulfill({ json: { ...(await (await route.fetch()).json()), ended } });
  });
  const free = await hold(page, "**/s/test/*");
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(page.getByText("Converting the first part.")).toBeVisible();
  await button(page, "Why is it converted?").click();
  await expect(page.locator(".why li")).toHaveText(reasons);
  await page.keyboard.press("Escape");
  free();
  await expect(problem(page)).toHaveText(
    "The server can't convert this film any further. Its file may be damaged at this place.",
  );
  await expectAccessible(page);
  ended = "disk_full";
  await button(page, "Try again").click();
  await expect(problem(page)).toHaveText(
    "The server can't convert the rest of this film, because its disk is full. An admin has to make room.",
  );
  await expect(button(page, "Try again")).toBeFocused();
});

test("the start page is small, and only playing a converted film loads the player for it", async ({
  page,
  own,
}) => {
  await begin(own, page);
  await own.addLibrary(await own.app(), "Films");
  const scripts: Promise<Buffer>[] = [];
  page.on(
    "response",
    (answer) => new URL(answer.url()).pathname.endsWith(".js") && scripts.push(answer.body()),
  );
  await page.goto("/");
  await expect(title(page)).toHaveText("No films yet");
  const sizes = (await Promise.all(scripts)).map((script) => gzipSync(script).length);
  const kilobytes = sizes.reduce((sum, size) => sum + size, 0) / 1000;
  console.log(`start page: ${kilobytes.toFixed(1)} KB of JavaScript, gzipped`);
  // Decision 0007.
  expect(kilobytes).toBeLessThanOrEqual(150);
  expect(kilobytes).toBeGreaterThan(20);
});

test("a library's folders are confirmed, emptied and left out, each by its own button", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Harbour" }]);
  own.change((db) => db.run("UPDATE library_folders SET confirmed = 0"));
  await page.goto("/libraries");
  await expect(page.getByText("The server reads nothing here until you confirm")).toBeVisible();
  await expectAccessible(page);
  own.letTimePass();
  await page.getByRole("button", { name: /^Use this folder: / }).click();
  await field(page, "Password").fill("seven green lamps by the harbour");
  await button(page, "Continue").click();
  await expect(page.getByText("Files: 1")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Films", exact: true })).toBeFocused();
  await lookedThrough(own);

  const [{ folders }] = (await detailsOf(app)) as [LibraryDetails];
  for (const file of readdirSync(folders[0]!.path)) rmSync(join(folders[0]!.path, file));
  await choose(page, "Films", "Look again through Films");
  await expect(page.getByText("Not reachable, or suddenly empty.")).toBeVisible();
  await expect(page.getByText("Films: 1")).toBeVisible();
  await page.getByRole("button", { name: /^It really is empty: / }).click();
  await expect(page.getByRole("dialog")).toContainText("within 90 days");
  await expectAccessible(page);
  await button(page, "It really is empty").click();
  await expect(page.getByText("Films: 0")).toBeVisible();

  await choose(page, "Films", "Change Films");
  await field(page, "Name").fill("Old films");
  await button(page, "Save").click();
  await expect(page.getByRole("heading", { name: "Old films", exact: true })).toBeVisible();
  await choose(page, "Old films", "Look again through Old films");
  await expect(page.getByText("The server looks through all libraries.")).toBeVisible();
  await choose(page, "Old films", "Remove Old films");
  await expect(page.getByRole("dialog")).toContainText("The files stay where they are.");
  await button(page, "Remove").click();
  await expect(page.getByRole("heading", { name: "Old films", exact: true })).toHaveCount(0);
  await expect(button(page, "Add a library")).toBeFocused();
});

test("two admins who change one library at once both get what they changed", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addLibrary(app, "Films");
  const newFolder = () => {
    const folder = join(own.media, crypto.randomUUID());
    mkdirSync(folder);
    return folder;
  };
  const [first, second, third, fourth] = [
    (await detailsOf(app))[0]!.folders[0]!.path,
    newFolder(),
    newFolder(),
    newFolder(),
  ];
  const { id } = (await detailsOf(app))[0]!;
  const now = async () => {
    const [{ name, folders }] = (await detailsOf(app)) as [LibraryDetails];
    return [name, ...folders.map(({ path }) => path).sort()];
  };
  const other = async (change: { name?: string; folders?: string[] }) =>
    expect((await app.changeLibrary(id, change)).status).toBe(200);
  // Nobody tells this page: the two are at it in the same second.
  await page.route("**/v1/live", (route) => route.abort());
  await page.goto("/libraries");
  await choose(page, "Films", "Change Films");
  await other({ folders: [first, second] });
  await field(page, "Name").fill("Old films");
  // Left out and chosen again is no change.
  await button(page, `Leave out ${first}`).click();
  await addFolder(page, first);
  await button(page, "Save").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await now()).toEqual(["Old films", ...[first, second].sort()]);

  await choose(page, "Old films", "Change Old films");
  await other({ name: "Older films" });
  await button(page, `Leave out ${second}`).click();
  await button(page, "Save").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await now()).toEqual(["Older films", first]);

  // And when it is told, it takes in the other's folders while the form is open.
  await page.unroute("**/v1/live");
  await page.reload();
  await choose(page, "Older films", "Change Older films");
  await addFolder(page, third);
  await other({ folders: [first, fourth] });
  await expect(page.getByRole("dialog").getByText(fourth)).toBeVisible({ timeout: 15_000 });
  await button(page, "Save").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await now()).toEqual(["Older films", ...[first, third, fourth].sort()]);
});

test("nothing that was asked before the folder list or the form was closed counts after that", async ({
  page,
  own,
}) => {
  await noteAnswers(page);
  await begin(own, page);
  const folder = join(own.media, "films");
  mkdirSync(folder, { recursive: true });
  await page.route("**/v1/live", (route) => route.abort());
  await page.goto("/libraries");
  await button(page, "Add a library").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  const steps = [
    () => picker.locator("ul button").first().click(),
    async () => {
      await picker.getByRole("textbox").fill(folder);
      await picker.getByRole("button", { name: "Use this folder" }).click();
    },
  ];
  for (const step of steps) {
    await button(page, "Choose a folder").click();
    await expect(picker).toBeVisible();
    const free = await hold(page, "**/v1/server-folders?path=*");
    await step();
    await picker.getByRole("button", { name: "Cancel" }).click();
    await expect(picker).toBeHidden();
    await dealtWith(page, "/v1/server-folders", free);
    await expect(picker).toBeHidden();
    await expect(page.getByText(folder)).toHaveCount(0);
    await page.unroute("**/v1/server-folders?path=*");
  }

  // The library is saved, and the page is still asking for the list with it. Only for that: nobody tells it more.
  await field(page, "Name").fill("Films");
  await addFolder(page, folder);
  const free = await hold(page, "**/v1/libraries/details");
  const asked = page.waitForRequest("**/v1/libraries/details");
  await button(page, "Add").click();
  await asked;
  await button(page, "Cancel").click();
  await button(page, "Add a library").click();
  await field(page, "Name").fill("The next one");
  await dealtWith(page, "/v1/libraries/details", free);
  await expect(field(page, "Name")).toHaveValue("The next one");
});

test("the form of a library brings up no keyboard, and its folders fit in a low window", async ({
  page,
  own,
}) => {
  await page.addInitScript(() => {
    const ask = window.matchMedia;
    window.matchMedia = (query) =>
      query === "(pointer: coarse)" ? ({ matches: true } as MediaQueryList) : ask(query);
  });
  await begin(own, page);
  await page.goto("/libraries");
  await page.evaluate(() => {
    // Not for a moment either.
    addEventListener("focusin", ({ target }) => target instanceof HTMLInputElement && (document.title = "keyboard"));
  });
  await button(page, "Add a library").click();
  await expect(page.getByRole("heading", { name: "Add a library" })).toBeFocused();
  await expect(page).toHaveTitle("Libraries - Rustfin");
  await button(page, "Choose a folder").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  await expect(picker).toBeVisible();
  const list = picker.locator("ul");
  // The second one is the first at 200%.
  for (const [width, height] of [[1280, 800], [640, 400], [390, 844], [320, 568]] as const) {
    await page.setViewportSize({ width, height });
    await picker.evaluate((node) => node.scrollTo(0, 0));
    for (const name of ["Use this folder", "Cancel"])
      await expect(picker.getByRole("button", { name })).toBeInViewport({ ratio: 1 });
    const last = await picker.evaluate((node) => {
      const button = node.querySelector("[type=submit]")!.getBoundingClientRect();
      return Math.round(node.getBoundingClientRect().bottom - button.bottom);
    });
    // The space at the end of the dialog and its edge, so nothing is covered for nothing.
    expect(last).toBe(25);
    const rows = await list.evaluate((node) => {
      const [first] = node.children;
      return node.clientHeight / first!.getBoundingClientRect().height;
    });
    expect(Math.abs((rows % 1) - 0.5)).toBeLessThan(0.1);
  }

  // Nothing is below the buttons where they stay in sight, and they don't when they would cover the rest.
  const path = picker.getByRole("textbox");
  const isSeen = (what: typeof list) =>
    what.evaluate((node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return node.contains(document.elementFromPoint(left + width / 2, top + height / 2));
    });
  for (const [width, height, size] of [[640, 360, "100%"], [320, 568, "200%"]] as const) {
    await page.setViewportSize({ width, height });
    await page.evaluate((size) => document.documentElement.style.setProperty("font-size", size), size);
    await list.locator("button").first().focus();
    await expect.poll(() => isSeen(list.locator("button").first())).toBe(true);
    await path.focus();
    await expect.poll(() => isSeen(path)).toBe(true);
    await path.fill("no path");
    await path.press("Enter");
    await expect.poll(() => isSeen(problem(picker))).toBe(true);
  }
  await picker.evaluate((node) => node.scrollTo(0, 0));
  await expect.poll(() => isSeen(list)).toBe(true);

  // Nor does it stay over what a search has found.
  await page.goto("/");
  const search = page.getByRole("searchbox");
  await search.fill("harb");
  await search.press("Enter");
  await expect(title(page)).toHaveText("Nothing found");
  await expect(search).not.toBeFocused();
});

test("the page of the libraries only says what an owner doesn't know yet", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Harbour" }, { name: "Broken", isBroken: true }]);
  let has_key = false;
  await page.route("**/v1/tmdb", (route) => route.fulfill({ json: { has_key, problem: null } }));
  await page.goto("/libraries");
  await expect(page.getByText("Films: 2")).toBeVisible();
  await expect(page.getByText("Files that can't be read: 1")).toBeVisible();
  // Without a key no film has information, and this says what to do.
  await expect(page.getByText("With a free key from TMDB")).toBeVisible();
  await expect(page.getByText("Without information from TMDB")).toHaveCount(0);
  has_key = true;
  own.change((db) => db.run("UPDATE titles SET tmdb_at = 1"));
  await page.reload();
  await expect(page.getByText("Without information from TMDB: 2")).toBeVisible();
  await expect(page.getByText("in the file's name, such as")).toBeVisible();
  await expectAccessible(page);

  // Nothing about a library that nobody looked through yet, but that its turn comes.
  await page.route("**/v1/libraries/details", async (route) => {
    const libraries = (await (await route.fetch()).json()) as LibraryDetails[];
    const none = { films: 0, unmatched: 0, broken: 0, looked_at: null, looking: null };
    const json = libraries.map((library) => ({
      ...library,
      ...none,
      folders: library.folders.map((folder) => ({ ...folder, files: 0 })),
    }));
    await route.fulfill({ json });
  });
  await page.reload();
  await expect(page.getByText("The server looks through it soon.")).toBeVisible();
  await expect(page.getByText(/Films: |Files: /)).toHaveCount(0);
});

test("the key for TMDB is saved or refused, and never shown again", async ({ page, own }) => {
  await noteAnswers(page);
  await begin(own, page);
  // No test asks TMDB itself.
  let has_key = false;
  await page.route("**/v1/tmdb", (route) => route.fulfill({ json: { has_key, problem: null } }));
  let held = Promise.resolve();
  await page.route("**/v1/tmdb/key", async (route) => {
    await held;
    const refusal = { error: "conflict", message: "TMDB doesn't take this key." };
    if (route.request().method() === "PUT" && !route.request().postData()!.includes("good"))
      return route.fulfill({ status: 409, json: refusal });
    has_key = route.request().method() === "PUT";
    return route.fulfill({ status: 204 });
  });
  await page.goto("/libraries");
  await expect(link(page, "API settings at TMDB")).toBeVisible();
  await button(page, "Add your key").click();
  await field(page, "Key").fill("wrong");
  await button(page, "Save").click();
  await expect(problem(page)).toHaveText("TMDB doesn't take this key.");
  await expect(field(page, "Key")).toBeFocused();
  await field(page, "Key").fill("good");
  await button(page, "Save").click();
  await expect(page.getByText("The key works.")).toBeVisible();
  // Also not in the field, which isn't in the text of the page.
  await button(page, "Use another key").click();
  await expect(field(page, "Key")).toHaveValue("");
  await expect(page.locator("body")).not.toContainText("good");
  await field(page, "Key").fill("good, but not now");
  await button(page, "Cancel").click();
  await button(page, "Use another key").click();
  await button(page, "Show password").click();
  await expect(field(page, "Key")).toHaveValue("");

  // The answer to a form that was closed does nothing to the next one.
  // After a yes the form asks for this part of the page again before it goes.
  for (const [late, last] of [["wrong", "/v1/tmdb/key"], ["good", "/v1/tmdb"]] as const) {
    await field(page, "Key").fill(late);
    let free = () => {};
    held = new Promise((resolve) => (free = resolve));
    await button(page, "Save").click();
    await button(page, "Cancel").click();
    await button(page, "Use another key").click();
    await field(page, "Key").fill("the next one");
    await dealtWith(page, last, free);
    await expect(field(page, "Key")).toHaveValue("the next one");
  }
  await button(page, "Cancel").click();
  await button(page, "Remove the key").click();
  await expect(button(page, "Add your key")).toBeVisible();
});

test("the page about Rustfin has the words and the logo that others ask for", async ({
  page,
  own,
}) => {
  await begin(own, page);
  for (const address of ["/about", "/libraries"]) {
    await page.goto(address);
    await expect(
      page.getByText(
        "This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.",
      ),
    ).toBeVisible();
    const logo = page.getByRole("img", { name: "The Movie Database (TMDB)" });
    await expect.poll(() => logo.evaluate((node: HTMLImageElement) => node.naturalWidth)).toBeGreaterThan(0);
  }
  await page.goto("/about");
  await expect(page.getByText(/^Version \d/)).toBeVisible();
  await expect(link(page, "FFmpeg's license")).toBeVisible();
});

for (const [size, layout] of [
  [{ width: 320, height: 568 }, "normal"],
  [PHONE, "normal"],
  [COMPUTER, "normal"],
  [TV, "tv"],
] as const) {
  test(`the pages with films stand in nobody's way at ${size.width} px, ${layout} layout`, async ({
    page,
    own,
  }) => {
    test.slow();
    const app = await begin(own, page);
    const long = "A Very Long Name That Goes On And On Until Nobody Can Read It Any More";
    const ids = await own.addFilms(app, "Films", [
      { name: long, year: 2001, poster: PICTURE, backdrop: PICTURE },
      { name: "w".repeat(60) },
      { name: "Broken", isBroken: true },
    ]);
    await page.setViewportSize(size);
    const check = async () => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(size.width);
      await expectAccessible(page);
      for (const stop of await page.locator("a:visible, button:visible, input:visible").all()) {
        // A link in a sentence is as high as its line.
        if (await stop.evaluate((node) => node.parentElement!.tagName === "P")) continue;
        expect((await stop.boundingBox())!.height).toBeGreaterThanOrEqual(44);
      }
    };
    await page.goto(`/?layout=${layout}`);
    await expect(films(page)).toHaveCount(3);
    await check();
    await menu(page).click();
    await check();
    for (const address of [`/film/${ids[long]}`, `/film/${ids["w".repeat(60)]}`, "/about"]) {
      await page.goto(address);
      await expect(title(page)).toBeVisible();
      await expect(page.locator("main")).toContainText(/mp4|Version/);
      await check();
    }
    await page.goto("/libraries");
    await choose(page, "Films", "Change Films");
    await check();
    await button(page, "Choose a folder").click();
    await expect(page.getByRole("dialog", { name: "Choose a folder" })).toBeVisible();
    await check();
  });
}

test("with text twice as large everything still fits on the smallest phone", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "The Quiet Harbour", year: 1998 }]);
  const size = { width: 320, height: 568 };
  await page.setViewportSize(size);
  const fits = async () =>
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(size.width);
  for (const address of ["/", `/film/${ids["The Quiet Harbour"]}`, "/libraries", "/account", "/about"]) {
    await page.goto(address);
    await page.evaluate(() => document.documentElement.style.setProperty("font-size", "200%"));
    await expect(title(page)).toBeVisible();
    await fits();
  }
  // Its button is there too, and on a wider phone further from the edge than the menu is wide.
  const rows = page.locator("nav");
  for (const { width: right, height: bottom } of [size, PHONE]) {
    if (right === PHONE.width) {
      await page.setViewportSize(PHONE);
      await page.goto("/");
      await page.evaluate(() => document.documentElement.style.setProperty("font-size", "200%"));
    }
    await menu(page).click();
    await expect(rows).toBeVisible();
    for (const row of await rows.locator("a, button").all()) {
      await row.focus();
      const { x, y, width, height } = (await row.boundingBox())!;
      expect(x).toBeGreaterThanOrEqual(0);
      expect(x + width).toBeLessThanOrEqual(right);
      expect(y + height).toBeLessThanOrEqual(bottom);
      expect(await row.evaluate((node) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
    }
    await page.keyboard.press("Escape");
  }
  // Where the poster stands beside the words.
  size.width = 768;
  await page.setViewportSize(size);
  await films(page).click();
  await expect(link(page, "Play")).toBeVisible();
  await fits();
});

test("the wall and its bar keep their shape at every width, and when the page is scrolled", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await addMany(own, app, 300);
  own.change((db) => db.run("UPDATE titles SET name = 'A long name that takes more than two lines on a tile' WHERE id LIKE '%2'"));
  const search = page.getByRole("searchbox");
  const button = menu(page);
  const boxOf = async (what: typeof search) => (await what.boundingBox())!;
  await page.goto("/");
  for (const [width, columns] of [[320, 2], [390, 3], [640, 0], [663, 0], [1280, 0], [1920, 8]] as const) {
    await page.setViewportSize({ width, height: 800 });
    const shape = () =>
      page.locator("ul[role=list]").evaluate((node) => {
        const heights = [...node.children].map((tile) => Math.round(tile.getBoundingClientRect().height));
        return { columns: getComputedStyle(node).gridTemplateColumns.split(" ").length, heights };
      });
    const { columns: now, heights } = await shape();
    if (columns) expect(now).toBe(columns);
    expect(new Set(heights).size).toBe(1);
    for (const words of [page.locator("header .name"), button]) {
      expect((await boxOf(words)).height).toBe(48);
      expect(await words.evaluate((node) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
    }
    await page.evaluate(() => scrollTo(0, 2_000));
    for (const part of [search, button]) {
      await expect(part).toBeInViewport({ ratio: 1 });
      await expect.poll(async () => (await boxOf(part)).y).toBe(8);
    }
    // Below its button, wherever that is.
    await button.click();
    expect((await boxOf(page.locator("nav"))).y).toBe(56);
    await page.keyboard.press("Escape");
    await page.evaluate(() => scrollTo(0, 0));
  }

  // When a phone is turned the button is somewhere else. Its keyboard, and the bars of its browser, change the height.
  await page.evaluate(() => addEventListener("resize", () => (document.title = String(innerHeight))));
  await button.click();
  await page.setViewportSize({ width: 1920, height: 600 });
  await expect(page).toHaveTitle("600");
  await expect(page.locator("nav")).toBeVisible();
  await page.setViewportSize({ width: 600, height: 1920 });
  await expect(page.locator("nav")).toBeHidden();
});

test("in a low window the name of a film is in sight", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "The Quiet Harbour", backdrop: PICTURE }]);
  // A computer's window at 200%.
  await page.setViewportSize({ width: 640, height: 360 });
  await page.goto(`/film/${ids["The Quiet Harbour"]}`);
  await expect(title(page)).toBeInViewport({ ratio: 1 });
});

test("with a remote a film is a few presses away", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "One", seconds: 60 }, { name: "Two" }, { name: "Three" }]);
  await page.setViewportSize(TV);
  await page.goto("/?layout=tv");
  await expect(link(page, /One/)).toBeFocused();
  expect((await reachedByArrows(page)).size).toBe(await page.locator("a, button, input").count());

  // The menu, and out of it again.
  await menu(page).focus();
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowDown");
  await expect(page.locator("nav").getByRole("link", { name: "Films" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(page.locator("nav").getByRole("link", { name: "Libraries" })).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(page.locator("nav")).toBeHidden();

  await link(page, /One/).focus();
  await page.keyboard.press("Enter");
  await expect(title(page)).toHaveText("One");
  await link(page, "Play").focus();
  await page.keyboard.press("Enter");
  await expect(video(page)).toBeFocused();
  await canPlay(page);
  await video(page).evaluate((node: HTMLVideoElement) => node.pause());
  const before = await now(page);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => now(page)).toBeGreaterThan(before + 9);
  await page.keyboard.press("ArrowUp");
  await expect(link(page, "Back")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(video(page)).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Enter");
  await expect(title(page)).toHaveText("One");
});
