// Films: the wall, a film, playing it, and the libraries, against a real server with small test films.
import { expect, type Page } from "@playwright/test";
import type { Client, LibraryDetails, PlaybackPass } from "@rustfin/toolkit";
import { chmodSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import {
  button,
  COMPUTER,
  expectAccessible,
  field,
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
const video = (page: Page) => page.locator("video");
const position = (page: Page) => page.evaluate(() => Math.round(scrollY));
const now = (page: Page) => video(page).evaluate((node: HTMLVideoElement) => node.currentTime);

/** An admin's app, and this browser signed in as them. */
async function begin(own: Server, page: Page) {
  await own.claim();
  await signIn(page);
  return own.app();
}

/** Films that are only in the database: `Film 00000` and on. */
async function addMany(own: Server, app: Client, count: number) {
  const added = await own.addLibrary(app, "Many");
  if (added.status !== 201) throw new Error(added.data.error);
  own.change((db) => {
    const add = db.prepare(
      `INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
       VALUES (?1, ?2, ?1, ?1, ?1, ?1, 0)`,
    );
    for (let i = 0; i < count; i++) add.run(`film ${String(i).padStart(5, "0")}`, added.data.id);
  });
  return added.data.id;
}

/** Changes what the server says about its libraries. */
const changeDetails = (page: Page, change: (library: LibraryDetails) => object) =>
  page.route("**/v1/libraries/details", async (route) => {
    const libraries = (await (await route.fetch()).json()) as LibraryDetails[];
    await route.fulfill({ json: libraries.map((library) => ({ ...library, ...change(library) })) });
  });

test("a new server says what to do first, and an admin adds a folder with films", async ({
  page,
  own,
}) => {
  await begin(own, page);
  own.letTimePass();
  await page.goto("/");
  await expect(title(page)).toHaveText("Add your films");
  await expectAccessible(page);
  await link(page, "Add a library").click();
  await expect(title(page)).toHaveText("Libraries");
  await button(page, "Add a library").click();
  await field(page, "Name").fill("Films");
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
  await path.fill(own.media);
  await path.press("Enter");
  await expect(picker).toBeHidden();
  await expect(page.getByText(own.media, { exact: true })).toBeVisible();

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
  await expect(page.getByText("Films is added.")).toBeVisible();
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
  const picker = page.getByRole("dialog");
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
    { name: "a walk 2019 final" },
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
    /a walk 2019 final/,
  ]);
  const poster = page.locator("li img");
  await expect(poster).toHaveCount(1);
  await expect.poll(() => poster.evaluate((node: HTMLImageElement) => node.naturalWidth)).toBe(342);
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
  const library = await addMany(own, app, 10_000);
  await page.setViewportSize(PHONE);
  await page.goto("/");
  await expect(films(page).first()).toHaveAttribute("href", "/film/film 00000");
  // All the way down, page after page.
  const end = page.locator('[href="/film/film 09999"]');
  await expect(async () => {
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await expect(end).toBeInViewport({ timeout: 100 });
  }).toPass({ timeout: 60_000 });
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

  // Films that come before it don't push it away. A new library says that something changed.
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
  await own.addLibrary(app, "Another");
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
  await expect(films(page)).toHaveText([/film 00012/]);
  const answered = page.waitForResponse("**/v1/titles?*search=slow*");
  free();
  await answered;
  await expect(films(page)).toHaveText([/film 00012/]);

  await search.fill("nothing like it");
  await expect(title(page)).toHaveText("Nothing found");
  await expect(page.getByText("“nothing like it”")).toBeVisible();
  await expectAccessible(page);
  await link(page, "Show all films").click();
  await expect(search).toHaveValue("");
  await expect(link(page, /film 00000/)).toBeVisible();
});

test("the wall says what goes on when there is nothing on it", async ({ page, own }) => {
  const app = await begin(own, page);
  await app.addAccount({ ...ROBIN, role: "regular" });
  const { data } = await own.addLibrary(app, "Films");
  await changeDetails(page, () => ({ looking: { found: 40, done: 31 } }));
  await page.goto("/");
  await expect(title(page)).toHaveText("Looking for your films");
  await expect(page.getByText("31 files done so far.")).toBeVisible();
  // They come by themselves.
  own.change((db) =>
    db.run(
      `INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
       VALUES ('first', ?, 'First', 'first', 'first', 'first', 0)`,
      [(data as { id: string }).id],
    ),
  );
  await own.addLibrary(app, "Other");
  await expect(films(page)).toHaveText([/First/]);
  await expect(page.getByText("62 files done so far.")).toBeVisible();

  await changeDetails(page, ({ folders }) => ({
    folders: folders.map((folder) => ({ ...folder, state: "offline" })),
  }));
  await page.reload();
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

test("nobody sees the films of whoever was here before", async ({ page, own }) => {
  const app = await begin(own, page);
  await app.addAccount({ ...ROBIN, role: "regular" });
  await own.addFilms(app, "Films", [{ name: "Not for Robin" }]);
  await page.goto("/");
  await expect(films(page)).toHaveCount(1);
  await page.getByRole("button", { name: "Menu" }).click();
  await button(page, "Sign out").click();
  await field(page, "Name").fill(ROBIN.name);
  await field(page, "Password").fill(ROBIN.password);
  // Even before the server answers.
  await page.route("**/v1/titles*", () => {});
  await button(page, "Sign in").click();
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(page.getByText("Not for Robin")).toHaveCount(0);
});

test("a film says what it is, or why it doesn't play, to an admin and to others", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const added = await app.addAccount({ ...ROBIN, role: "regular" });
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
  const libraries = (await app.listLibraries()).data as { id: string }[];
  await app.changeAccount((added.data as { id: string }).id, {
    libraries: libraries.map(({ id }) => id),
  } as never);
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
  const before = await now(page);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => now(page)).toBeGreaterThan(before + 9);
  await page.keyboard.press("ArrowLeft");
  await expect.poll(() => now(page)).toBeLessThan(before + 2);

  await video(page).evaluate((node: HTMLVideoElement) => void (node.currentTime = 45));
  await page.keyboard.press(" ");
  await expect.poll(() => now(page)).toBeGreaterThan(45.3);
  await back.click();
  await expect(title(page)).toHaveText("Harbour");
  await expect.poll(playing).toEqual([]);

  // Also when the tab goes to another page.
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(video(page)).toHaveJSProperty("readyState", 4);
  await expect.poll(playing).toHaveLength(1);
  await page.goto("about:blank");
  await expect.poll(playing).toEqual([]);
});

test("a pass that ended is renewed without a word, or the page says why it can't go on", async ({
  page,
  own,
}) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(video(page)).toHaveJSProperty("readyState", 4);
  const jump = (to: number) =>
    video(page).evaluate((node: HTMLVideoElement, to) => {
      node.currentTime = to;
      void node.play().catch(() => {});
    }, to);
  /** Makes the browser ask the server again: it may have all of so small a film already. */
  const forget = () =>
    video(page).evaluate((node: HTMLVideoElement) => {
      node.src = `${node.src.split("?")[0]}?${Date.now()}`;
    });
  await jump(20);
  await expect.poll(() => now(page)).toBeGreaterThan(20.2);
  await video(page).evaluate((node: HTMLVideoElement) => node.pause());

  const renewed = page.waitForResponse("**/pass");
  own.change((db) => db.run("UPDATE playbacks SET pass_made_at = 0"));
  await forget();
  expect((await renewed).status()).toBe(200);
  await expect(video(page)).toHaveJSProperty("readyState", 4);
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
  await expect(video(page)).toHaveJSProperty("readyState", 4);
  expect(await now(page)).toBeGreaterThan(20);

  const [playback] = (await app.listPlayback()).data as { id: string }[];
  await app.stopAnyPlayback(playback!.id);
  await forget();
  await expect(problem(page)).toHaveText("An admin stopped this film.");
  await button(page, "Go on from here").click();
  await expect(video(page)).toHaveJSProperty("readyState", 4);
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
  await expect(video(page)).toHaveJSProperty("readyState", 4);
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
  await expect(link(page, "Back to the film")).toBeFocused();
  await expectAccessible(page);

  const message = "The server converts as many films as it can right now. Try again in a while.";
  await page.route("**/v1/me/playback", (route) =>
    route.fulfill({ status: 409, json: { error: "too_many_conversions", message } }),
  );
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(problem(page)).toHaveText(message);
  await page.unroute("**/v1/me/playback");
  await button(page, "Try again").click();
  await expect(video(page)).toHaveJSProperty("readyState", 4);
});

test("a converted film plays from the server's playlist, jumps, and says why it is converted", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  // As the server sends it: all of the playlist at once, and parts of 4 seconds.
  mkdirSync(outputDir, { recursive: true });
  const inputs = ["-f", "lavfi", "-i", "testsrc2=s=320x180:r=10:d=60", "-f", "lavfi", "-i", "sine=d=60"];
  const video264 = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "40"];
  const hls = ["-f", "hls", "-hls_time", "4", "-hls_playlist_type", "vod", "-start_number", "0"];
  const parts = ["-hls_segment_filename", join(outputDir, "%d.ts"), join(outputDir, "index.m3u8")];
  runFfmpeg(...inputs, ...video264, "-c:a", "aac", "-ac", "2", ...hls, ...parts);
  const reason = "The picture is HEVC, which not every browser plays.";
  await page.route("**/v1/me/playback", async (route) => {
    const pass = (await (await route.fetch()).json()) as PlaybackPass;
    const address = "/s/test/index.m3u8";
    const reasons = [{ code: "picture_format", message: reason }];
    await route.fulfill({
      status: 201,
      json: { ...pass, address, kind: "hls", way: "both", reasons },
    });
  });
  const asked: string[] = [];
  await page.route("**/s/test/*", (route) => {
    const name = new URL(route.request().url()).pathname.split("/").at(-1)!;
    asked.push(name);
    const contentType = name.endsWith(".ts") ? "video/mp2t" : "application/vnd.apple.mpegurl";
    return route.fulfill({ body: readFileSync(join(outputDir, name)), contentType });
  });
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect(video(page)).toHaveJSProperty("readyState", 4, { timeout: 20_000 });
  expect(Math.round(await video(page).evaluate((node: HTMLVideoElement) => node.duration))).toBe(60);
  await video(page).evaluate((node: HTMLVideoElement) => {
    node.currentTime = 50;
    void node.play().catch(() => {});
  });
  await expect.poll(() => now(page), { timeout: 20_000 }).toBeGreaterThan(50.3);
  expect(asked).toContain("12.ts");

  await button(page, "Why is it converted?").click();
  await expect(page.getByText(reason)).toBeVisible();
  await expectAccessible(page);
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

  own.change((db) => db.run("UPDATE library_folders SET offline_since = 1"));
  await page.reload();
  await expect(page.getByText("Not reachable, or suddenly empty.")).toBeVisible();
  await page.getByRole("button", { name: /^It really is empty: / }).click();
  await expect(page.getByRole("dialog")).toContainText("within 90 days");
  await expectAccessible(page);
  await button(page, "It really is empty").click();
  await expect(page.getByText("Films: 0")).toBeVisible();

  await button(page, "Change Films").click();
  await field(page, "Name").fill("Old films");
  await button(page, "Save").click();
  await expect(page.getByRole("heading", { name: "Old films", exact: true })).toBeVisible();
  await button(page, "Look again through Old films").click();
  await expect(page.getByText("The server looks through all libraries.")).toBeVisible();
  await button(page, "Remove Old films").click();
  await expect(page.getByRole("dialog")).toContainText("The files stay where they are.");
  await button(page, "Remove").click();
  await expect(page.getByRole("heading", { name: "Old films", exact: true })).toHaveCount(0);
  await expect(button(page, "Add a library")).toBeFocused();
});

test("the key for TMDb is saved or refused, and never shown again", async ({ page, own }) => {
  await begin(own, page);
  // No test asks TMDb itself.
  let has_key = false;
  await page.route("**/v1/tmdb", (route) => route.fulfill({ json: { has_key, problem: null } }));
  await page.route("**/v1/tmdb/key", (route) => {
    const refusal = { error: "conflict", message: "TMDb doesn't take this key." };
    if (route.request().method() === "PUT" && !route.request().postData()!.includes("good"))
      return route.fulfill({ status: 409, json: refusal });
    has_key = route.request().method() === "PUT";
    return route.fulfill({ status: 204 });
  });
  await page.goto("/libraries");
  await expect(link(page, "API settings at TMDb")).toBeVisible();
  await button(page, "Add your key").click();
  await field(page, "Key").fill("wrong");
  await button(page, "Save").click();
  await expect(problem(page)).toHaveText("TMDb doesn't take this key.");
  await expect(field(page, "Key")).toBeFocused();
  await field(page, "Key").fill("good");
  await button(page, "Save").click();
  await expect(page.getByText("The key works.")).toBeVisible();
  await expect(page.locator("body")).not.toContainText("good");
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
    await expect(films(page)).toHaveCount(2);
    await check();
    await page.getByRole("button", { name: "Menu" }).click();
    await check();
    for (const address of [`/film/${ids[long]}`, `/film/${ids["w".repeat(60)]}`, "/about"]) {
      await page.goto(address);
      await expect(title(page)).toBeVisible();
      await expect(page.locator("main")).toContainText(/mp4|Version/);
      await check();
    }
    await page.goto("/libraries");
    await button(page, "Change Films").click();
    await check();
    await button(page, "Choose a folder").click();
    await expect(page.getByRole("dialog", { name: "Choose a folder" })).toBeVisible();
    await check();
  });
}

test("with a remote a film is a few presses away", async ({ page, own }) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "One", seconds: 60 }, { name: "Two" }, { name: "Three" }]);
  await page.setViewportSize(TV);
  await page.goto("/?layout=tv");
  await expect(link(page, /One/)).toBeFocused();
  expect((await reachedByArrows(page)).size).toBe(await page.locator("a, button, input").count());

  // The menu, and out of it again.
  await page.getByRole("button", { name: "Menu" }).focus();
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
  await expect(video(page)).toHaveJSProperty("readyState", 4);
  await video(page).evaluate((node: HTMLVideoElement) => node.pause());
  const before = await now(page);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => now(page)).toBeGreaterThan(before + 9);
  await page.keyboard.press("ArrowUp");
  await expect(link(page, "Back")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(title(page)).toHaveText("One");
});
