// Series: the wall with both kinds, the page of a series, and going on with the next episode, against a real server
// with small test videos.
import { expect, type Page } from "@playwright/test";
import type { Client, LibraryDetails, TitleDetails } from "@rustfin/toolkit";
import {
  button,
  COMPUTER,
  dealtWith,
  expectAccessible,
  field,
  filmWithChoices,
  hold,
  noteAnswers,
  PHONE,
  PICTURE,
  problem,
  type Server,
  signIn,
  testAlone as test,
  title,
  TV,
} from "./server.ts";

const link = (page: Page, name: string | RegExp) => page.getByRole("link", { name });
const wall = (page: Page) => page.locator("main > ul").getByRole("link");
const row = (page: Page) => page.getByRole("region", { name: "Continue watching" });
const tabs = (page: Page) => page.getByRole("navigation", { name: "What to show" });
const seasons = (page: Page) => page.getByRole("navigation", { name: "Seasons" });
const episodes = (page: Page) => page.locator("[data-episode]");
const video = (page: Page) => page.locator("video");
const next = (page: Page) => page.getByRole("dialog");
/** A finger or a mouse that moves. */
const move = (page: Page, x: number) => page.mouse.move(x, 300);

async function begin(own: Server, page: Page) {
  await own.claim();
  await signIn(page);
  return own.app();
}

/** `Comet` with this many short episodes in one season. */
const short = (count: number, seconds = 2) =>
  Object.fromEntries(
    Array.from({ length: count }, (_, i) => [`Comet/Season 1/Comet S01E0${i + 1}.mp4`, { seconds }]),
  );
const first = (n: number) => `Comet/Season 1/Comet S01E0${n}.mp4`;

async function detailsOf(app: Client, id: string) {
  const { data } = await app.getTitle(id);
  return data as TitleDetails;
}

/** Watches this up to here on another device. */
async function watch(app: Client, title_id: string, position_ms: number) {
  const started = await app.startPlayback({ title_id });
  if (started.status !== 201) throw new Error(started.data.error);
  expect((await app.stopPlayback(started.data.id, { position_ms })).status).toBe(204);
}

const isPlaying = (page: Page, id: string) =>
  expect(async () => {
    expect(new URL(page.url()).pathname).toBe(`/play/${id}`);
    const at = await video(page).evaluate((node: HTMLVideoElement) => !node.paused && node.currentTime);
    expect(at).toBeGreaterThan(0.1);
  }).toPass({ timeout: 20_000 });

/** Marks the player, to know it again. */
const markPlayer = (page: Page) =>
  video(page).evaluate((node) => Object.assign(node, { isTheSame: true }));

/** To the end, without a jump: that would be a sign that someone is there. */
const atEnd = (page: Page, timeout = 20_000) =>
  expect(video(page)).toHaveJSProperty("ended", true, { timeout });

test("films and series have a tab each, and the way back leads to the same one and place", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Harbour", year: 1998 }]);
  const ids = await own.addSeries(
    app,
    "Series",
    { "Comet/Season 1/Comet S01E01.mp4": {} },
    { Comet: { year: 2008, lastYear: 2013, poster: PICTURE } },
  );
  own.change((db) => {
    const add = db.prepare(
      `INSERT INTO titles (id, library_id, kind, name, sort_name, search_name, key, added_at)
       SELECT ?1, library_id, 'series', ?1, ?1, ?1, ?1, 0 FROM titles WHERE id = ?2`,
    );
    for (let i = 0; i < 300; i++) add.run(`series ${String(i).padStart(3, "0")}`, ids["Comet"]!);
  });
  await page.setViewportSize(PHONE);
  await page.goto("/");
  await expect(wall(page)).toHaveText([/Harbour\s*1998/]);
  await expect(page).toHaveTitle("Films - Rustfin");
  await expect(tabs(page).getByRole("link")).toHaveText(["Films", "Series"]);
  await expect(tabs(page).locator("[aria-current]")).toHaveText("Films");
  await expectAccessible(page);

  await tabs(page).getByRole("link", { name: "Series" }).click();
  await expect(page).toHaveURL("/?kind=series");
  await expect(wall(page).first()).toHaveText(/Comet\s*2008–2013/);
  await expect(tabs(page).locator("[aria-current]")).toHaveText("Series");
  await expect(page).toHaveTitle("Series - Rustfin");
  const middle = page.locator('[href="/series/series 200"]');
  const top = async () => Math.round((await middle.boundingBox())!.y);
  await expect(async () => {
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await expect(page.locator('[href="/series/series 299"]')).toBeInViewport({ timeout: 100 });
  }).toPass();
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  await page.evaluate((to) => scrollTo(0, to), height * 0.66);
  await expect(middle).toBeVisible();
  await middle.evaluate((node) => scrollBy(0, node.getBoundingClientRect().top - 300));
  for (const back of [() => page.goBack(), () => link(page, "All series").click()]) {
    await middle.click();
    await expect(title(page)).toHaveText("series 200");
    await back();
    await expect(page).toHaveURL("/?kind=series");
    await expect(middle).toBeFocused();
    await expect.poll(async () => Math.abs((await top()) - 300)).toBeLessThanOrEqual(1);
  }
  // Also after a reload, and from a page that was opened by its address.
  await page.reload();
  await expect(tabs(page).locator("[aria-current]")).toHaveText("Series");
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "All series").click();
  await expect(wall(page).first()).toHaveText(/Comet/);

  // The last tab that was pressed counts, whichever answer comes last.
  const free = await hold(page, /\/v1\/titles\?.*kind=film/);
  await tabs(page).getByRole("link", { name: "Films" }).click();
  await tabs(page).getByRole("link", { name: "Series" }).click();
  await expect(page).toHaveURL("/?kind=series");
  free();
  await expect(tabs(page).locator("[aria-current]")).toHaveText("Series");
  await expect(wall(page).first()).toHaveText(/Comet/);
});

test("who has only series sees them without tabs, and an empty library says what it looks for", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await app.addLibrary({ name: "Series", kind: "series", folders: [own.makeFilms([])] });
  await page.goto("/");
  await expect(title(page)).toHaveText("No series yet");
  await expect(page.getByText("The server found no series in your folders.")).toBeVisible();
  await expectAccessible(page);
  await own.addSeries(app, "More series", { "Comet/Season 1/Comet S01E01.mp4": {} });
  await page.reload();
  await expect(wall(page)).toHaveText([/Comet/]);
  await expect(tabs(page)).toHaveCount(0);
  await expect(title(page)).toHaveText("Series");
  await expect(page.getByRole("searchbox", { name: "Search series" })).toBeVisible();
  await page.route("**/v1/titles?*", (route) => route.abort());
  await page.goto("/?kind=series");
  await expect(title(page)).toHaveText("Your series didn't load");
});

test("a search finds films, series and episodes, and an episode leads to its season, in sight", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  await own.addFilms(app, "Films", [{ name: "Night Comet" }]);
  const ids = await own.addSeries(app, "Series", {
    "Comet/Season 1/Comet S01E01 - Harbour.mp4": {},
    "Comet/Season 2/Comet S02E01.mp4": {},
  });
  // The second season is long.
  own.change((db) => {
    const add = db.prepare(
      `INSERT INTO titles (id, library_id, kind, series_id, season, episode, last_episode, name, sort_name,
         search_name, key, added_at)
       SELECT ?1, library_id, 'episode', id, 2, ?2, ?2, ?3, ?3, lower(?3), ?1, 0 FROM titles WHERE id = ?4`,
    );
    for (let i = 2; i <= 200; i++) add.run(`two ${i}`, i, i === 150 ? "The Long Comet Night" : "", ids["Comet"]!);
  });
  await page.setViewportSize({ width: 360, height: 740 });
  await page.goto("/?kind=series");
  await expect(tabs(page)).toBeVisible();
  await page.getByRole("searchbox", { name: "Search" }).fill("comet");
  await expect(wall(page)).toHaveText([
    /Comet/,
    /Night Comet/,
    /The Long Comet Night\s*Comet\s*S2 E150/,
  ]);
  await expect(tabs(page)).toHaveCount(0);
  const heights = await wall(page).evaluateAll((all) => all.map((one) => one.parentElement!.offsetHeight));
  expect(new Set(heights).size).toBe(1);
  await expectAccessible(page);

  await wall(page).last().click();
  const hit = page.locator('[data-episode="two 150"]');
  await expect(hit).toBeFocused();
  await expect(hit).toBeInViewport({ ratio: 1 });
  await expect(seasons(page).locator("[aria-current]")).toHaveText("Season 2");
  await expect(episodes(page)).toHaveCount(200);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360);
  await page.goBack();
  await expect(wall(page).last()).toBeFocused();
  // Without the search the same tab is there again.
  await button(page, "Clear the search").click();
  await expect(page).toHaveURL("/?kind=series");
  await expect(wall(page)).toHaveText([/Comet/]);
});

test("the page of a series has its seasons and episodes, and how far someone is", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(
    app,
    "Series",
    {
      "Comet/Season 1/Comet S01E01 - Harbour.mp4": { still: PICTURE, description: "A ship comes in." },
      "Comet/Season 1/Comet S01E02E03 - Two at Once.mp4": { seconds: 200 },
      "Comet/Season 1/Comet S01E04.mp4": {},
      "Comet/Season 2/Comet S02E01.mp4": {},
      "Comet/Specials/Comet S00E01.mp4": {},
      "Comet/Interview.mp4": {},
    },
    { Comet: { year: 2008, lastYear: 2013, age: 12, description: "Ships.", backdrop: PICTURE } },
  );
  await page.goto(`/series/${ids["Comet"]}`);
  await expect(title(page)).toHaveText("Comet");
  await expect(page.locator(".facts li")).toHaveText(["2008–2013", "Age 12 and up"]);
  await expect(link(page, "Play")).toHaveAttribute("href", `/play/${ids["Comet/Season 1/Comet S01E01 - Harbour.mp4"]}`);
  await expect(seasons(page).getByRole("link")).toHaveText(["Season 1", "Season 2", "Specials", "Other videos"]);
  await expect(episodes(page)).toHaveText([/1\. Harbour\s*1 min/, /2–3\. Two at Once\s*3 min/, /Episode 4/]);
  await expect(page.getByText("A ship comes in.")).toBeVisible();
  await expect(page.locator(".seasons img").first()).toHaveJSProperty("naturalWidth", 300);
  await expectAccessible(page);

  // A long text is cut, and only that has a button for the rest.
  own.change((db) =>
    db.run("UPDATE titles SET description = ? WHERE id = ?", ["Words. ".repeat(200), ids["Comet/Season 1/Comet S01E04.mp4"]!]),
  );
  await page.reload();
  const text = page.getByText(/^Words/);
  await expect(button(page, "Read more")).toHaveCount(1);
  const height = (await text.boundingBox())!.height;
  await button(page, "Read more").click();
  await expect(button(page, "Read less")).toBeFocused();
  expect((await text.boundingBox())!.height).toBeGreaterThan(2 * height);
  await expect(page).toHaveURL(`/series/${ids["Comet"]}`);

  await watch(app, ids["Comet/Season 1/Comet S01E02E03 - Two at Once.mp4"]!, 80_000);
  await expect(link(page, "Carry on with S1 E2–3")).toBeVisible();
  await expect(episodes(page).nth(1)).toContainText("2 min left");
  await expect(page.locator(".seasons .bar")).toHaveCount(1);

  // Each on its own, and all of them. The open season stays, though another one comes next.
  const more = async (what: string, does: string) => {
    await button(page, `More for ${what}`).click();
    await button(page, does).click();
  };
  await more("1. Harbour", "Mark as watched");
  await expect(episodes(page).first()).toContainText("Watched");
  await expect(page.getByText("Watched: 1 of 3")).toBeVisible();
  await more("Season 1", "Mark the whole season as watched");
  await expect(page.getByText("Watched: 3 of 3")).toBeVisible();
  await expect(link(page, "Carry on with S2 E1")).toBeVisible();
  await expect(seasons(page).locator("[aria-current]")).toHaveText("Season 1");
  await expect(episodes(page)).toHaveCount(3);
  await more("Comet", "Mark the whole series as watched");
  await expect(page.locator(".facts li").last()).toHaveText("Watched");
  await more("Comet", "Mark the whole series as not watched");
  await expect(page.getByText(/^Watched/)).toHaveCount(0);
  await expect(link(page, "Play")).toBeVisible();
  // A refusal says why.
  await page.route("**/watched", (route) => route.abort());
  await more("1. Harbour", "Mark as watched");
  await expect(problem(page)).toContainText("The server doesn't answer.");

  await seasons(page).getByRole("link", { name: "Specials" }).click();
  await expect(page).toHaveURL(`/series/${ids["Comet"]}?season=${ids["Comet/Specials"]}`);
  await expect(episodes(page)).toHaveText([/Episode 1/]);
  await page.reload();
  await expect(seasons(page).locator("[aria-current]")).toHaveText("Specials");
  await seasons(page).getByRole("link", { name: "Other videos" }).click();
  await expect(episodes(page)).toHaveText([/Interview/]);
  // The way back is one step, however many seasons were open.
  await page.goto("/");
  await link(page, /Comet/).click();
  await seasons(page).getByRole("link", { name: "Season 2" }).click();
  await expect(page).toHaveURL(/season=/);
  await seasons(page).getByRole("link", { name: "Specials" }).click();
  await expect(episodes(page)).toHaveText([/Episode 1/]);
  await link(page, "All series").click();
  await expect(page).toHaveURL("/");
  await expect(link(page, /Comet/)).toBeFocused();
});

test("a late answer about a season doesn't show in another one", async ({ page, own }) => {
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", {
    "Comet/Season 1/Comet S01E01 - One.mp4": {},
    "Comet/Season 2/Comet S02E01 - Two.mp4": {},
  });
  const slow = `/v1/titles/${ids["Comet/Season 1"]}/episodes`;
  const free = await hold(page, `**${slow}`);
  await page.goto(`/series/${ids["Comet"]}`);
  await expect(page.getByRole("heading", { name: "Season 1" })).toBeVisible();
  await seasons(page).getByRole("link", { name: "Season 2" }).click();
  await expect(episodes(page)).toHaveText([/Two/]);
  await dealtWith(page, slow, free);
  await expect(episodes(page)).toHaveText([/Two/]);
});

test("a series that is away or gone says so, and so does one whose next episode can't be played", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", {
    [first(1)]: {},
    [first(2)]: {},
  });
  own.change((db) => db.run("UPDATE files SET broken = 'unreadable' WHERE title_id = ?", [ids[first(1)]!]));
  await page.goto(`/series/${ids["Comet"]}`);
  await expect(page.getByText("S1 E1 comes next, but the server can't read its file.")).toBeVisible();
  await expect(episodes(page).first()).toContainText("Damaged");
  await expect(episodes(page).getByRole("link")).toHaveCount(0);
  await expect(link(page, "Play")).toHaveCount(0);
  await expectAccessible(page);
  own.change((db) => {
    db.run("UPDATE files SET broken = NULL");
    db.run("UPDATE library_folders SET offline_since = 1");
  });
  await page.reload();
  await expect(page.getByText("The server can't reach this series' folder right now.")).toBeVisible();
  await expect(episodes(page).first()).toContainText("Not reachable");
  await page.goto("/");
  await expect(wall(page)).toHaveText([/Comet\s*Not reachable/]);
  await wall(page).click();
  await expect(title(page)).toHaveText("Comet");
  own.change((db) => db.run("UPDATE titles SET missing_since = 1"));
  await page.reload();
  await expect(title(page)).toHaveText("No such series");
  await expectAccessible(page);
});

test("a series is in the row once, with the episode to go on with, and a press plays that", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", {
    [first(1)]: { seconds: 200 },
    [first(2)]: {},
  });
  await watch(app, ids[first(1)]!, 80_000);
  await page.goto("/");
  await expect(row(page).getByRole("link")).toHaveText([/Comet\s*S1 E1\s*2 min left/]);
  await watch(app, ids[first(1)]!, 199_000);
  await expect(row(page).getByRole("link")).toHaveText([/^\s*Comet\s*S1 E2\s*$/]);
  await expect(row(page).locator(".bar")).toHaveCount(0);
  await row(page).getByRole("link").click();
  await isPlaying(page, ids[first(2)]!);
  await expect(page).toHaveTitle("Comet · S1 E2 - Rustfin");
});

test("the next episode starts by itself in the same player, and the way back is the series' page", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  // Long enough: in one under 20 seconds a place right before the last twentieth can be too near to the end for the
  // server to take that as another one.
  const file = filmWithChoices(outputDir, 24);
  const ids = await own.addSeries(app, "Series", {
    [first(1)]: { file },
    [first(2)]: { file },
    [first(3)]: { file },
  });
  await page.clock.install();
  await page.goto("/?kind=series");
  await wall(page).click();
  await episodes(page).first().click();
  await isPlaying(page, ids[first(1)]!);
  await markPlayer(page);
  await expect(page.locator(".which")).toHaveText("Comet · S1 E1");
  // What someone picks counts for the next one too.
  await move(page, 200);
  await button(page, "Sound and subtitles").click();
  const panel = page.getByRole("group", { name: "Sound and subtitles", exact: true });
  await panel.getByRole("radio", { name: /German/ }).first().click();
  await expect(panel.getByRole("radio", { name: /German/ }).first()).toBeChecked();
  await page.keyboard.press("Escape");
  const told: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.endsWith("/position")) told.push("place");
    if (request.method() === "POST" && pathname.endsWith("/playback")) told.push("start");
  });
  await atEnd(page, 45_000);
  await expect(next(page)).toContainText("Next episode");
  await expect(next(page)).toContainText("S1 E2");
  await expect(next(page).getByRole("timer")).toHaveText(/^Starts in \d+ s$/);
  await expect(button(page, "Start now")).toBeFocused();
  await page.clock.fastForward(10_000);
  await isPlaying(page, ids[first(2)]!);
  await expect(next(page)).toHaveCount(0);
  await expect(video(page)).toHaveJSProperty("isTheSame", true);
  // The place of the first one was saved before the second began.
  expect(told.slice(0, told.lastIndexOf("start"))).toContain("place");
  expect((await detailsOf(app, ids[first(1)]!)).progress?.is_watched).toBe(true);
  await expect(page.locator(".which")).toHaveText("Comet · S1 E2");
  await move(page, 220);
  await button(page, "Sound and subtitles").click();
  await expect(panel.getByRole("radio", { name: /German/ }).first()).toBeChecked();
  await page.keyboard.press("Escape");

  // At once, with the button in the bar.
  await move(page, 240);
  await button(page, "Next episode").click();
  await isPlaying(page, ids[first(3)]!);
  await expect(video(page)).toHaveJSProperty("isTheSame", true);
  // It is the last one.
  await expect(button(page, "Next episode")).toHaveCount(0);
  await move(page, 260);
  await link(page, "Back").click();
  await expect(page).toHaveURL(`/series/${ids["Comet"]}`);
  await expect(page.locator(`[data-episode="${ids[first(3)]}"]`)).toBeFocused();
  await link(page, "All series").click();
  await expect(page).toHaveURL("/?kind=series");
});

test("whoever stays stays, and a press starts the next one now", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", short(2));
  await page.clock.install();
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "Play").click();
  await atEnd(page);
  await expect(next(page)).toBeVisible();
  await expectAccessible(page);
  await button(page, "Stay").click();
  await expect(next(page)).toHaveCount(0);
  await expect(video(page)).toBeFocused();
  await page.clock.fastForward(30_000);
  await expect(page).toHaveURL(`/play/${ids[first(1)]}`);
  await expect(video(page)).toHaveJSProperty("ended", true);
  // Once more from the beginning, and then on with it.
  await video(page).evaluate((node: HTMLVideoElement) => node.play());
  await expect(video(page)).toHaveJSProperty("ended", false);
  await atEnd(page);
  await button(page, "Start now").click();
  await isPlaying(page, ids[first(2)]!);
  // Opened from the button at the top, so that is where they were.
  await move(page, 200);
  await link(page, "Back").click();
  await expect(link(page, /^(Play|Carry on)/)).toBeFocused();
});

test("after four episodes in a row it asks whether someone is still there", async ({ page, own }) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", short(9));
  await page.clock.install();
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "Play").click();
  const goOn = async (from: number) => {
    await isPlaying(page, ids[first(from)]!);
    await atEnd(page);
    await expect(next(page)).toContainText("Starts in");
    await page.clock.fastForward(10_000);
  };
  // Someone moves something in the second one, so the count begins there.
  await goOn(1);
  await isPlaying(page, ids[first(2)]!);
  await move(page, 300);
  await goOn(2);
  await goOn(3);
  await goOn(4);
  await isPlaying(page, ids[first(5)]!);
  await atEnd(page);
  await expect(next(page)).toContainText("Are you still there?");
  await expect(next(page).getByRole("timer")).toHaveCount(0);
  await expectAccessible(page);
  await page.clock.fastForward(60_000);
  await expect(next(page)).toContainText("Are you still there?");
  await expect(page).toHaveURL(`/play/${ids[first(5)]}`);
  await button(page, "Go on").click();
  await goOn(6);
  await isPlaying(page, ids[first(7)]!);
});

test("the seconds are in sight in full screen too, whichever button made it that", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", short(3));
  await page.clock.install();
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "Play").click();
  await isPlaying(page, ids[first(1)]!);
  const isFull = () => page.evaluate(() => document.fullscreenElement?.tagName);
  const isSeen = () =>
    button(page, "Start now").evaluate((node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return document.elementFromPoint(left + width / 2, top + height / 2) === node;
    });
  await video(page).focus();
  await page.keyboard.press("f");
  await expect.poll(isFull).toBe("MAIN");
  await atEnd(page);
  await expect.poll(isSeen).toBe(true);
  await page.clock.fastForward(10_000);
  await isPlaying(page, ids[first(2)]!);
  expect(await isFull()).toBe("MAIN");
  await page.keyboard.press("f");
  await expect.poll(isFull).toBeUndefined();
  // As the player's own button does it.
  await page.evaluate(() =>
    addEventListener("keyup", () => void document.querySelector("video")!.requestFullscreen(), { once: true }),
  );
  await page.keyboard.press("x");
  await expect.poll(isFull).toBe("VIDEO");
  await atEnd(page);
  await expect.poll(isSeen).toBe(true);
  await page.clock.fastForward(10_000);
  await isPlaying(page, ids[first(3)]!);
  expect(await isFull()).toBe("VIDEO");
});

test("under an iPhone's own player it goes on without a word, and leaves that to ask", async ({ page, own }) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", short(5));
  await page.clock.install();
  // As an iPhone has it, which none of these browsers is.
  await page.addInitScript(() => {
    let isOver = true;
    Object.defineProperty(HTMLVideoElement.prototype, "webkitDisplayingFullscreen", { get: () => isOver });
    Object.assign(HTMLVideoElement.prototype, { webkitExitFullscreen: () => void (isOver = false) });
  });
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "Play").click();
  await markPlayer(page);
  for (const n of [1, 2, 3]) {
    await isPlaying(page, ids[first(n)]!);
    await atEnd(page);
    await page.clock.fastForward(5_000);
    await expect(next(page)).toHaveCount(0);
    await page.clock.fastForward(5_000);
  }
  await isPlaying(page, ids[first(4)]!);
  await atEnd(page);
  await expect(next(page)).toContainText("Are you still there?");
  await expect(video(page)).toHaveJSProperty("webkitDisplayingFullscreen", false);
  await expect(video(page)).toHaveJSProperty("isTheSame", true);
});

test("a next episode that can't be played says why, and one that the browser holds back waits for a press", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addSeries(app, "Series", short(3));
  await page.clock.install();
  await page.goto(`/series/${ids["Comet"]}`);
  await link(page, "Play").click();
  await isPlaying(page, ids[first(1)]!);
  own.change((db) => db.run("UPDATE files SET broken = 'unreadable' WHERE title_id = ?", [ids[first(2)]!]));
  await atEnd(page);
  await page.clock.fastForward(10_000);
  await expect(next(page)).toContainText("The next episode didn't start");
  await expect(problem(page)).toHaveText(/\w+/);
  await expect(page).toHaveURL(`/play/${ids[first(1)]}`);
  await expectAccessible(page);
  own.change((db) => db.run("UPDATE files SET broken = NULL"));
  await page.evaluate(() => {
    const { play } = HTMLMediaElement.prototype;
    HTMLMediaElement.prototype.play = function () {
      HTMLMediaElement.prototype.play = play;
      return Promise.reject(new DOMException("a press first", "NotAllowedError"));
    };
  });
  await button(page, "Try again").click();
  await expect(next(page)).toContainText("Your browser wants a press before it goes on.");
  await expect(page).toHaveURL(`/play/${ids[first(2)]}`);
  await button(page, "Start now").click();
  await expect(next(page)).toHaveCount(0);
  await isPlaying(page, ids[first(2)]!);
});

test("an admin adds a library for series, and it says what is in it", async ({ page, own }) => {
  const app = await begin(own, page);
  await page.goto("/");
  await button(page, "Add a library").click();
  await expect(field(page, "Name")).toHaveValue("Films");
  await page.getByRole("radio", { name: "Series" }).check();
  await expect(field(page, "Name")).toHaveValue("Series");
  await field(page, "Name").fill("Evenings");
  await page.getByRole("radio", { name: "Films" }).check();
  await expect(field(page, "Name")).toHaveValue("Evenings");
  await page.getByRole("radio", { name: "Series" }).check();
  await expectAccessible(page);
  await button(page, "Choose a folder").click();
  const picker = page.getByRole("dialog", { name: "Choose a folder" });
  await picker.getByRole("textbox").fill(own.makeFilms([]));
  await picker.getByRole("textbox").press("Enter");
  await expect(picker).toBeHidden();
  await button(page, "Add").click();
  await expect(title(page)).toHaveText("Libraries");
  const [library] = (await app.listLibraryDetails()).data as LibraryDetails[];
  expect(library).toMatchObject({ name: "Evenings", kind: "series" });

  await own.addSeries(app, "More", short(3));
  await page.reload();
  await expect(page.getByText("Series: 1")).toBeVisible();
  await expect(page.getByText("Episodes: 3")).toBeVisible();
  await button(page, "More for More").click();
  await button(page, "Change More").click();
  await expect(page.getByRole("radio")).toHaveCount(0);
});

for (const [size, layout] of [
  [{ width: 320, height: 568 }, "normal"],
  [{ width: 360, height: 740 }, "normal"],
  [COMPUTER, "normal"],
  [TV, "tv"],
] as const) {
  test(`the screens of series stand in nobody's way at ${size.width} px, ${layout} layout`, async ({
    page,
    own,
  }) => {
    test.slow();
    const app = await begin(own, page);
    const long = "A Very Long Name That Goes On And On Until Nobody Can Read It Any More";
    await own.addFilms(app, "Films", [{ name: "Harbour" }]);
    const ids = await own.addSeries(
      app,
      "Series",
      {
        "Comet/Season 1/Comet S01E01.mp4": { seconds: 2, still: PICTURE, description: "Words. ".repeat(40) },
        [`Comet/Season 1/Comet S01E02 - ${long}.mp4`]: { seconds: 200 },
        [`${long}/${"w".repeat(60)}.mp4`]: {},
      },
      { Comet: { year: 2008, lastYear: 2013, poster: PICTURE, backdrop: PICTURE, description: long } },
    );
    // Thirty of them.
    own.change((db) => {
      const add = db.prepare(
        `INSERT INTO titles (id, library_id, kind, series_id, season, episode, last_episode, name, sort_name, search_name, key, added_at)
         SELECT ?1, library_id, ?2, id, ?3, ?4, ?4, '', '', '', ?1, 0 FROM titles WHERE id = ?5`,
      );
      for (let i = 2; i <= 30; i++) {
        add.run(`season ${i}`, "season", i, null, ids["Comet"]!);
        add.run(`episode ${i}`, "episode", i, 1, ids["Comet"]!);
      }
    });
    await watch(app, ids[`Comet/Season 1/Comet S01E02 - ${long}.mp4`]!, 80_000);
    await page.setViewportSize(size);
    const check = async () => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(size.width);
      await expectAccessible(page);
      for (const stop of await page.locator("a:visible, button:visible, input:visible").all())
        expect((await stop.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    };
    await page.goto(`/?kind=series&layout=${layout}`);
    await expect(wall(page)).toHaveCount(2);
    await expect(row(page).getByRole("link")).toHaveCount(1);
    await check();
    await page.goto(`/series/${ids["Comet"]}`);
    await expect(episodes(page)).toHaveCount(2);
    await check();
    // The last season is a few keys away, and comes into sight.
    await seasons(page).getByRole("link", { name: "Season 1", exact: true }).focus();
    for (let i = 0; i < 29; i++) await page.keyboard.press(layout === "tv" ? "ArrowRight" : "Tab");
    const last = seasons(page).getByRole("link", { name: "Season 30" });
    await expect(last).toBeFocused();
    await expect(last).toBeInViewport({ ratio: 1 });
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/season=season%2030/);
    await expect(last).toBeFocused();
    await expect(last).toBeInViewport({ ratio: 1 });
    if (layout === "tv") {
      await page.keyboard.press("ArrowDown");
      await expect(button(page, "More for Season 30")).toBeFocused();
      await page.keyboard.press("ArrowUp");
      await expect(seasons(page).locator(":focus")).toHaveCount(1);
    }
    await page.goto(`/play/${ids["Comet/Season 1/Comet S01E01.mp4"]}`);
    await video(page).evaluate((node: HTMLVideoElement) => node.play());
    await atEnd(page);
    await expect(next(page)).toBeVisible();
    await check();
    if (layout === "tv") {
      await page.keyboard.press("ArrowRight");
      await expect(button(page, "Stay")).toBeFocused();
    }
  });
}
