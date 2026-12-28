// Carrying on with a film, its subtitles and its sounds, against a real server with small test films. Only `offer`
// and `holdLines` make up what no test film has, or what has to come piece by piece.
import { expect, type Page } from "@playwright/test";
import type {
  Account,
  Client,
  Library,
  LibraryDetails,
  NewPlayback,
  PlaybackPass,
  TitleDetails,
} from "@rustfin/toolkit";
import { rmSync } from "node:fs";
import {
  button,
  COMPUTER,
  dealtWith,
  expectAccessible,
  filmToConvert,
  filmWithChoices,
  filmWithOneSound,
  hold,
  linesUpTo,
  noteAnswers,
  otherPage,
  PHONE,
  PICTURE,
  problem,
  reachedByArrows,
  ROBIN,
  type Server,
  signIn,
  testAlone as test,
  title,
  TV,
  typeSignIn,
} from "./server.ts";

const link = (page: Page, name: string | RegExp) => page.getByRole("link", { name });
/**
 * The player's bar goes away by itself while a film plays. How soon that is for a test depends on the machine, and
 * nothing under it can be pressed then.
 */
const wake = (page: Page) => page.evaluate(() => dispatchEvent(new PointerEvent("pointermove")));
/** With what leads back from the player. */
async function leave(page: Page) {
  await wake(page);
  await link(page, "Back").click();
}
const row = (page: Page) => page.getByRole("region", { name: "Continue watching" });
const wall = (page: Page) => page.locator("main > ul");
const video = (page: Page) => page.locator("video");
const now = (page: Page) => video(page).evaluate((node: HTMLVideoElement) => node.currentTime);
const pause = (page: Page) => video(page).evaluate((node: HTMLVideoElement) => node.pause());
const jump = (page: Page, to: number) =>
  video(page).evaluate((node: HTMLVideoElement, to) => void (node.currentTime = to), to);
const canPlay = (page: Page) =>
  expect
    .poll(() => video(page).evaluate((node: HTMLVideoElement) => !node.seeking && node.readyState))
    .toBeGreaterThanOrEqual(3);

async function begin(own: Server, page: Page) {
  await own.claim();
  await signIn(page);
  return own.app();
}

async function progressOf(app: Client, id: string) {
  const { data } = await app.getTitle(id);
  return (data as TitleDetails).progress;
}

/** Watches this film up to here on another device. */
async function watch(app: Client, title_id: string, position_ms: number) {
  const started = await app.startPlayback({ title_id });
  if (started.status !== 201) throw new Error(started.data.error);
  expect((await app.stopPlayback(started.data.id, { position_ms })).status).toBe(204);
}

/** Every place that this page tells the server from here on, and the ones that come with a stop. */
function listen(page: Page) {
  const told = { places: [] as number[], stops: [] as (string | null)[] };
  page.on("request", (request) => {
    const { pathname, searchParams } = new URL(request.url());
    if (pathname.endsWith("/position")) told.places.push(request.postDataJSON().position_ms);
    if (request.method() === "DELETE" && pathname.startsWith("/v1/me/playback/"))
      told.stops.push(searchParams.get("position_ms"));
  });
  return told;
}

test("someone carries on where they stopped, on another device, from the row or the film's page", async ({
  page,
  own,
  browser,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [
    { name: "Harbour", seconds: 60 },
    { name: "Meadow", seconds: 200 },
    { name: "Night Train" },
  ]);
  const id = ids["Harbour"]!;
  await watch(app, ids["Meadow"]!, 65_000);
  await page.goto(`/play/${id}`);
  await canPlay(page);
  await jump(page, 30);
  await canPlay(page);
  await pause(page);
  await expect.poll(async () => (await progressOf(app, id))?.position_ms).toBeGreaterThanOrEqual(30_000);

  const other = await otherPage(browser, own);
  await signIn(other);
  await other.goto("/");
  await expect(row(other).getByRole("link")).toHaveText([
    /Harbour\s*1 min left/,
    /Meadow\s*2 min left/,
  ]);
  await expect(wall(other).getByRole("link")).toHaveCount(3);
  await row(other).getByRole("link", { name: /Harbour/ }).click();
  await expect(other).toHaveURL(`/play/${id}`);
  await canPlay(other);
  expect(await now(other)).toBeGreaterThanOrEqual(30);
  await jump(other, 40);
  await expect.poll(() => now(other)).toBeGreaterThan(40.1);
  // Back to the wall, where it has the focus.
  await leave(other);
  await expect(other).toHaveURL("/");
  await expect(row(other).getByRole("link", { name: /Harbour/ })).toBeFocused();
  await expect.poll(async () => (await progressOf(app, id))?.position_ms).toBeGreaterThanOrEqual(40_000);

  // Its page has the new place, and the way to the start, which is only for once.
  await wall(other).getByRole("link", { name: /Harbour/ }).click();
  await expect(link(other, /^Carry on at 0:4\d$/)).toBeVisible();
  await link(other, "From the beginning").click();
  await canPlay(other);
  expect(await now(other)).toBeLessThan(20);
  await expect(other).toHaveURL(`/play/${id}`);
  await jump(other, 20);
  await expect.poll(() => now(other)).toBeGreaterThan(20.1);
  await other.reload();
  await canPlay(other);
  expect(await now(other)).toBeGreaterThanOrEqual(20);
  await leave(other);
  await expect(link(other, /^Carry on at 0:2\d$/)).toBeFocused();
  await other.close();

  // Seen to the end.
  await page.goto(`/play/${id}`);
  await canPlay(page);
  await jump(page, 59);
  await expect.poll(async () => (await progressOf(app, id))?.is_watched).toBe(true);
  await leave(page);
  await expect(link(page, "Play")).toBeVisible();
  await expect(page.getByText("Watched", { exact: true })).toBeVisible();
  await link(page, "All films").click();
  await expect(row(page).getByRole("link")).toHaveText([/Meadow/]);
});

test("the server hears one place at a time, none twice, and none before the player is where it begins", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  const id = ids["Harbour"]!;
  await watch(app, id, 30_000);
  const told = listen(page);
  // Whoever leaves before the film is there says nothing about where they are.
  const film = await hold(page, "**/s/*/video");
  await page.goto(`/play/${id}`);
  await expect(page.getByText("Starting…")).toBeVisible();
  await expect.poll(async () => (await app.listPlayback()).data).toHaveLength(1);
  await leave(page);
  await expect.poll(() => told.stops).toEqual([null]);
  film();
  await page.unroute("**/s/*/video");

  await link(page, /Carry on/).click();
  await canPlay(page);
  await pause(page);
  // The one of the pause is over then.
  const settled = page.waitForResponse(
    (answer) => answer.url().endsWith("/position") && !!answer.request().postData()?.includes("35000"),
  );
  await jump(page, 35);
  await settled;
  const free = await hold(page, "**/position");
  const first = page.waitForRequest("**/position");
  await jump(page, 40.5);
  await first;
  for (const to of [45.25, 50.5, 20.1236]) {
    await jump(page, to);
    await canPlay(page);
  }
  // Those in between are of no use to anyone.
  const last = page.waitForResponse(
    (answer) => answer.url().endsWith("/position") && !!answer.request().postData()?.includes("201"),
  );
  free();
  await last;
  expect(told.places.slice(-2)).toEqual([40_500, 20_124]);
  expect(told.places.filter((place) => !Number.isInteger(place) || place < 20_000)).toEqual([]);
  const count = told.places.length;
  // Nothing new.
  await jump(page, 20.2);
  await canPlay(page);
  // As if ten seconds had passed while it plays.
  await page.evaluate(() => {
    const read = Date.now;
    Date.now = () => read() + 20_000;
  });
  await jump(page, 25);
  await expect.poll(() => told.places.at(-1)).toBe(25_000);
  expect(told.places).toHaveLength(count + 1);
  await video(page).evaluate((node: HTMLVideoElement) => {
    node.playbackRate = 4;
    void node.play();
  });
  await page.evaluate(() => {
    const read = Date.now;
    // Every look at the clock is ten seconds later.
    let more = 0;
    Date.now = () => read() + (more += 10_000);
  });
  await expect.poll(() => told.places.length).toBeGreaterThan(count + 2);
  await pause(page);
  const at = Math.round((await now(page)) * 1000);
  await leave(page);
  await expect.poll(() => told.stops).toHaveLength(2);
  expect(Math.abs(Number(told.stops[1]) - at)).toBeLessThanOrEqual(1);
  expect(told.stops[1]).toMatch(/^\d+$/);
});

test("a converted film begins at its place, and says nothing before it is there", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const film = { name: "Harbour", file: filmToConvert(outputDir, 240) };
  const ids = await own.addFilms(app, "Films", [film]);
  await watch(app, ids["Harbour"]!, 130_000);
  const told = listen(page);
  // Until its first part is there, the player is at 0.
  await page.addInitScript(() => {
    const say = ({ target }: Event) => setTimeout(() => target!.dispatchEvent(new Event("pause")));
    addEventListener("loadedmetadata", say, true);
  });
  await page.goto(`/play/${ids["Harbour"]}`);
  await expect.poll(() => now(page), { timeout: 30_000 }).toBeGreaterThan(131.5);
  expect(await now(page)).toBeLessThan(170);
  await pause(page);
  await expect.poll(() => told.places.length).toBeGreaterThan(0);
  expect(told.places.filter((place) => place < 130_000)).toEqual([]);
});

test("back from any film in the row its tile has the focus, also when it goes to the front", async ({
  page,
  own,
}) => {
  test.slow();
  const app = await begin(own, page);
  const names = ["Harbour", "Meadow", "Night Train", "Rain"];
  const ids = await own.addFilms(app, "Films", names.map((name) => ({ name, seconds: 60 })));
  for (const name of names) await watch(app, ids[name]!, 10_000);
  const tiles = row(page).getByRole("link");
  for (const [layout, name] of [
    ["normal", "Meadow"],
    ["tv", "Night Train"],
  ] as const) {
    await page.goto(`/?layout=${layout}`);
    await expect(tiles.nth(2)).toContainText(name);
    await tiles.nth(2).click();
    await canPlay(page);
    await jump(page, 30);
    await expect.poll(() => now(page)).toBeGreaterThan(30.1);
    await leave(page);
    await expect(tiles.first()).toContainText(name);
    await expect(tiles.first()).toBeFocused();
  }
  // Seen to its end, it isn't in the row any more.
  await tiles.nth(2).click();
  await canPlay(page);
  await jump(page, 59);
  await expect(video(page)).toHaveJSProperty("ended", true);
  await leave(page);
  await expect(tiles).toHaveCount(3);
  await expect(tiles.first()).toBeFocused();
  // One at the other end of the row, whose film never began.
  await page.setViewportSize(PHONE);
  await hold(page, "**/s/*/video");
  await tiles.last().click();
  await expect(page.getByText("Starting…")).toBeVisible();
  await leave(page);
  await expect(tiles.last()).toBeFocused();
  await expect(tiles.last()).toBeInViewport({ ratio: 0.9 });
  // The same one, whose place comes only after the wall is there, and takes it to the front.
  await page.unroute("**/s/*/video");
  const address = (await tiles.last().getAttribute("href"))!;
  await tiles.last().click();
  await canPlay(page);
  await hold(page, "**/position");
  await jump(page, 40);
  await expect.poll(() => now(page)).toBeGreaterThan(40.1);
  let free = () => {};
  await page.route("**/v1/me/playback/*", async (route) => {
    if (route.request().method() === "DELETE") await new Promise<void>((go) => (free = go));
    await route.fallback();
  });
  await leave(page);
  await expect(tiles.last()).toBeFocused();
  free();
  await expect(tiles.first()).toHaveAttribute("href", address);
  await expect(tiles.first()).toBeFocused();
  await expect(tiles.first()).toBeInViewport({ ratio: 0.9 });
});

test("the last place counts on the wall and on the film's page, also when it is saved after they show", async ({
  page,
  own,
}) => {
  test.slow();
  const app = await begin(own, page);
  const names = Array.from({ length: 40 }, (_, i) => `Film ${String(i).padStart(2, "0")}`);
  const ids = await own.addFilms(app, "Films", names.map((name) => ({ name, seconds: 60 })));
  await page.setViewportSize(PHONE);
  // Only the stop says it.
  await hold(page, "**/position");
  const free: (() => void)[] = [];
  await page.route("**/v1/me/playback/*", async (route) => {
    if (route.request().method() === "DELETE") await new Promise<void>((go) => free.push(go));
    await route.fallback();
  });
  const middle = wall(page).getByRole("link", { name: /Film 20/ });
  const top = async () => Math.round((await middle.boundingBox())!.y);
  await page.goto("/");
  await expect(wall(page).getByRole("link").first()).toBeVisible();
  await page.evaluate(() => scrollTo(0, 1_500));
  await middle.click();
  await link(page, "Play").click();
  await canPlay(page);
  await jump(page, 30);
  await canPlay(page);
  const known = page.waitForResponse(`**/v1/titles/${ids["Film 20"]}`);
  await leave(page);
  await known;
  await expect(link(page, "Play")).toBeVisible();
  const empty = page.waitForResponse("**/v1/me/continue");
  await link(page, "All films").click();
  await empty;
  await expect(middle).toBeFocused();
  await expect(row(page)).toHaveCount(0);
  const before = await top();
  await expect.poll(() => free.length).toBe(1);
  free[0]!();
  await expect(row(page).getByRole("link")).toHaveText([/Film 20/]);
  // The row alone changed, and the wall stays where it is.
  await expect.poll(async () => Math.abs((await top()) - before)).toBeLessThanOrEqual(1);

  await middle.click();
  await link(page, /^Carry on at 0:3\d$/).click();
  await canPlay(page);
  await jump(page, 45);
  await canPlay(page);
  const old = page.waitForResponse(`**/v1/titles/${ids["Film 20"]}`);
  await leave(page);
  await old;
  await expect(link(page, /^Carry on at 0:3\d$/)).toBeVisible();
  await expect.poll(() => free.length).toBe(2);
  free[1]!();
  await expect(link(page, /^Carry on at 0:4\d$/)).toBeVisible();
});

test("a film in the row that can't be played leads to its page, which says why", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await watch(app, ids["Harbour"]!, 30_000);
  const [{ id, folders }] = (await app.listLibraryDetails()).data as [LibraryDetails];
  // As if its disk is off.
  rmSync(folders[0]!.path, { recursive: true });
  await app.lookThroughLibrary(id);
  await page.goto("/");
  await expect(row(page).getByRole("link")).toHaveText([/Harbour\s*Not reachable/]);
  await row(page).getByRole("link").click();
  await expect(page).toHaveURL(`/film/${ids["Harbour"]}`);
  await expect(page.getByText(/can't reach/)).toBeVisible();
});

test("a film is marked as watched or not from its page, and leaves the row", async ({ page, own }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  const id = ids["Harbour"]!;
  await watch(app, id, 30_000);
  await page.goto("/");
  await expect(row(page)).toBeVisible();
  await wall(page).getByRole("link").click();
  await expect(link(page, "Carry on at 0:30")).toHaveAttribute("href", `/play/${id}`);
  const more = button(page, "More for Harbour");
  await more.click();
  await expect(button(page, "Mark as not watched")).toBeVisible();
  await button(page, "Mark as watched").click();
  await expect(page.getByText("Watched", { exact: true })).toBeVisible();
  await expect(link(page, "Play")).toBeVisible();
  await expect(link(page, "From the beginning")).toHaveCount(0);
  await expect(more).toBeFocused();
  expect(await progressOf(app, id)).toMatchObject({ is_watched: true, position_ms: 0 });
  await link(page, "All films").click();
  await expect(wall(page).getByRole("link")).toBeFocused();
  await expect(row(page)).toHaveCount(0);

  await wall(page).getByRole("link").click();
  await more.click();
  await button(page, "Mark as not watched").click();
  await expect(page.getByText("Watched", { exact: true })).toHaveCount(0);
  await page.route("**/watched", (route) => route.abort());
  await more.click();
  await button(page, "Mark as watched").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
});

test("the row doesn't move the wall: not when it comes late, nor when it comes or goes", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const names = Array.from({ length: 40 }, (_, i) => `Film ${String(i).padStart(2, "0")}`);
  const ids = await own.addFilms(app, "Films", names.map((name) => ({ name, seconds: 60 })));
  await watch(app, ids["Film 07"]!, 30_000);
  await page.setViewportSize(PHONE);
  // Until the row is known there are no films to press yet.
  const free = await hold(page, "**/v1/me/continue");
  const answered = page.waitForResponse("**/v1/titles?*");
  await page.goto("/");
  await answered;
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(wall(page).getByRole("link")).toHaveCount(0);
  free();
  await expect(row(page)).toBeVisible();
  await expect(wall(page).getByRole("link").first()).toBeVisible();
  // It isn't there for a search.
  await page.getByRole("searchbox").fill("film 07");
  await expect(wall(page).getByRole("link")).toHaveCount(1);
  await expect(row(page)).toHaveCount(0);
  await button(page, "Clear the search").click();
  await expect(row(page)).toBeVisible();

  const middle = wall(page).getByRole("link", { name: /Film 20/ });
  const top = async () => Math.round((await middle.boundingBox())!.y);
  await page.evaluate(() => scrollTo(0, 1_500));
  await middle.evaluate((node) => scrollBy(0, node.getBoundingClientRect().top - 300));
  await expect.poll(async () => Math.abs((await top()) - 300)).toBeLessThanOrEqual(1);
  // Another device says so, and this one hears of it.
  for (const is_watched of [true, false]) {
    // Each move is of whole pixels in some browsers.
    const before = await top();
    if (is_watched) await app.setWatched(ids["Film 07"]!, { is_watched });
    else await watch(app, ids["Film 07"]!, 40_000);
    await expect(row(page)).toHaveCount(is_watched ? 0 : 1, { timeout: 15_000 });
    await expect.poll(async () => Math.abs((await top()) - before)).toBeLessThanOrEqual(1);
  }
  // Nor on the way back from a film, whose row has the last place by then.
  const last = await top();
  await middle.click();
  await expect(title(page)).toHaveText("Film 20");
  await page.goBack();
  await expect(middle).toBeFocused();
  await expect.poll(async () => Math.abs((await top()) - last)).toBeLessThanOrEqual(1);
});

test("nobody sees what someone else started, also when that answer comes late", async ({ page, own }) => {
  await noteAnswers(page);
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Not for Robin", seconds: 60 }]);
  await own.addFilms(app, "Others", [{ name: "Meadow" }]);
  const others = ((await app.listLibraries()).data as Library[]).find(({ name }) => name === "Others")!;
  const robin = (await app.addAccount({ ...ROBIN, role: "regular" })).data as Account;
  expect((await app.changeAccount(robin.id, { libraries: [others.id] })).status).toBe(200);
  await watch(app, ids["Not for Robin"]!, 30_000);
  await page.goto("/");
  await expect(row(page)).toBeVisible();
  // The next one is held back until robin is here.
  let free = () => {};
  const held = new Promise<void>((resolve) => (free = resolve));
  const asked = page.waitForRequest("**/v1/me/continue");
  await page.route(
    "**/v1/me/continue",
    async (route) => {
      const answer = await route.fetch();
      await held;
      await route.fulfill({ response: answer });
    },
    { times: 1 },
  );
  await wall(page).getByRole("link", { name: "Meadow" }).click();
  await link(page, "All films").click();
  await asked;
  await page.getByRole("button", { name: "Menu" }).click();
  await button(page, "Sign out").click();
  await expect(title(page)).toHaveText("Sign in");
  // Robin's own answer takes even longer.
  const freeOwn = await hold(page, "**/v1/me/continue");
  const answered = page.waitForResponse("**/v1/titles?*");
  await typeSignIn(page, ROBIN);
  await answered;
  await dealtWith(page, "/v1/me/continue", free);
  await expect(page.locator("ul[aria-busy=true]")).toBeVisible();
  await expect(page.getByText("Not for Robin")).toHaveCount(0);
  freeOwn();
  await expect(wall(page).getByRole("link")).toHaveText([/Meadow/]);
  await expect(page.getByText("Not for Robin")).toHaveCount(0);
});

/** The film whose second and third sound and subtitles are real, and a file with more beside it. */
const withChoices = (outputDir: string, name = "Harbour") => ({
  name,
  file: filmWithChoices(outputDir, 100),
  beside: { ".<b>Notes<b>.srt": linesUpTo(100, "Note") },
});

/** Answers as if every film had this, for what no test film can have. */
const offer = (page: Page, change: Partial<PlaybackPass>) =>
  page.route("**/v1/me/playback", async (route) => {
    const answer = await route.fetch();
    await route.fulfill({ response: answer, json: { ...(await answer.json()), ...change } });
  });

/** What this page asks for from here on when it starts a playback session. */
function listenToStarts(page: Page) {
  const asked: NewPlayback[] = [];
  page.on("request", (request) => {
    if (request.method() === "POST" && request.url().endsWith("/v1/me/playback"))
      asked.push(request.postDataJSON());
  });
  return asked;
}

/** A request for subtitles, which the test answers in pieces. */
type Asked = {
  address: string;
  isOver: boolean;
  send: (text: string) => void;
  end: () => void;
  cut: () => void;
};

/** Holds every request for subtitles until `answer` sends something. */
const holdLines = (page: Page) =>
  page.addInitScript(() => {
    const asked: Asked[] = [];
    Object.assign(window, { asked });
    const ask = window.fetch;
    const instead = (input: RequestInfo | URL, init?: RequestInit) => {
      const address = String(input);
      if (!address.includes("/subtitles/")) return ask(input, init);
      let body: ReadableStreamDefaultController<Uint8Array>;
      const stream = new ReadableStream<Uint8Array>({ start: (controller) => void (body = controller) });
      const one: Asked = {
        address,
        isOver: false,
        send: (text) => body.enqueue(new TextEncoder().encode(text)),
        end: () => body.close(),
        cut: () => body.error(new TypeError("cut off")),
      };
      init!.signal!.addEventListener("abort", () => {
        one.isOver = true;
        body.error(init!.signal!.reason);
      });
      asked.push(one);
      return Promise.resolve(new Response(stream));
    };
    Object.assign(window, { fetch: instead });
  });

/** What was asked for, and whether the page let go of it. */
const askedLines = (page: Page) =>
  page.evaluate(() =>
    (window as unknown as { asked: Asked[] }).asked.map(({ address, isOver }) => {
      const [, name, from] = /subtitles\/(\w+)\.vtt\?from=(\d+)$/.exec(address)!;
      return `${name} from ${Math.floor(Number(from) / 1000)}${isOver ? ", let go" : ""}`;
    }),
  );

/** Goes on with the answer to the last request. */
const answer = (page: Page, how: "send" | "end" | "cut", text = "") =>
  page.evaluate(
    ([how, text]) => (window as unknown as { asked: Asked[] }).asked.at(-1)![how as "send"](text!),
    [how, text],
  );

/** What the browser shows: the names of the tracks that are on, and all of their lines. */
const shown = (page: Page) =>
  video(page).evaluate((node: HTMLVideoElement) => {
    const tracks = [...node.textTracks].filter(({ mode }) => mode === "showing");
    const lines = tracks.flatMap(({ cues }) => [...(cues ?? [])] as VTTCue[]);
    return {
      tracks: tracks.map(({ label }) => label),
      lines: lines.map(({ startTime, endTime, text }) => `${startTime}-${endTime} ${text}`),
    };
  });

const panel = (page: Page) => page.getByRole("group", { name: "Sound and subtitles", exact: true });
async function openPanel(page: Page) {
  await wake(page);
  await button(page, "Sound and subtitles").click();
}
const choice = (page: Page, list: string, name: string | RegExp) =>
  panel(page).getByRole("group", { name: list }).getByRole("radio", { name });

/** The words that are on the film right now. */
const active = (page: Page) =>
  video(page).evaluate((node: HTMLVideoElement) =>
    [...node.textTracks].flatMap(({ activeCues }) =>
      [...(activeCues ?? [])].map((cue) => (cue as VTTCue).text),
    ),
  );

test("subtitles come in pieces, follow a jump and a broken connection, and no line is there twice", async ({
  page,
  own,
}, { outputDir }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [withChoices(outputDir)]);
  await holdLines(page);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await pause(page);
  // However long that took.
  await jump(page, 0);
  await canPlay(page);
  expect(await askedLines(page)).toEqual([]);
  await openPanel(page);
  await expect(panel(page).locator("label")).toHaveText([
    "English 5.1",
    "German stereo",
    "English commentary · mono",
    "Off",
    "English",
    "English for the hard of hearing",
    "German forced",
    "Unknown language <b>Notes<b>",
  ]);
  await expect(choice(page, "Subtitles", "Off")).toBeChecked();
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  await expectAccessible(page);

  await choice(page, "Subtitles", "English").first().click();
  await expect.poll(() => askedLines(page)).toEqual(["4 from 0"]);
  await answer(page, "send", "WEBVTT\n\n00:01.000 --> 00:02.5");
  await answer(page, "send", "00\n<i>One</i>\nand a h");
  await answer(page, "send", "alf\n\n");
  // Without waiting for what comes after it.
  const one = "1-2.5 <i>One</i>\nand a half";
  await expect.poll(() => shown(page)).toEqual({ tracks: ["English"], lines: [one] });
  await answer(page, "send", "\n\n00:20.000 --> 00:22.000\nTwo\n\n");
  await expect.poll(async () => (await shown(page)).lines).toEqual([one, "20-22 Two"]);

  // A jump to what is there asks for nothing, and one further on begins there.
  await jump(page, 15);
  await canPlay(page);
  await jump(page, 40);
  await expect.poll(() => askedLines(page)).toEqual(["4 from 0, let go", "4 from 40"]);
  // A line that is still shown there comes again, with a time that is a little different.
  await answer(page, "send", "WEBVTT\n\n00:20.001 --> 00:22.000\nTwo\n\n00:39.000 --> 00:44.000\nThree\n\n");
  await expect.poll(async () => (await shown(page)).lines).toEqual(["20.001-22 Two", "39-44 Three"]);
  await expect.poll(() => active(page)).toEqual(["Three"]);

  await jump(page, 41);
  await canPlay(page);
  // From where they are now, and not from the last line: the server would take long to go on from an old one.
  await answer(page, "cut");
  await expect
    .poll(() => askedLines(page))
    .toEqual(["4 from 0, let go", "4 from 40", "4 from 41"]);
  await answer(page, "send", "WEBVTT\n\n00:39.000 --> 00:44.000\nThree\n\n");
  await answer(page, "end");
  await expect.poll(async () => (await shown(page)).lines).toEqual(["39-44 Three"]);
  // All of it is there.
  await jump(page, 55);
  await canPlay(page);
  expect(await askedLines(page)).toHaveLength(3);
  // Nothing of it is on the page.
  expect(await page.content()).not.toContain("Three");
  // But what is before it isn't.
  await jump(page, 20);
  await expect.poll(async () => (await askedLines(page)).slice(3)).toEqual(["4 from 20"]);

  await choice(page, "Subtitles", "Off").click();
  await expect.poll(() => shown(page)).toEqual({ tracks: [], lines: [] });
  await expect(problem(page)).toHaveCount(0);
});

test("the subtitles in a film and beside it are there at their time, before and after a jump back", async ({
  page,
  own,
}, { outputDir }) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [withChoices(outputDir)]);
  // So the first lines aren't there at the start.
  await watch(app, ids["Harbour"]!, 61_000);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await pause(page);
  await openPanel(page);
  for (const [name, word] of [
    ["English", "Second"],
    [/Notes/, "Note"],
  ] as const) {
    await jump(page, 71);
    await canPlay(page);
    await choice(page, "Subtitles", name).first().click();
    await expect.poll(() => active(page)).toEqual([`${word} 70`]);
    await jump(page, 21);
    await expect.poll(() => active(page)).toEqual([`${word} 20`]);
    await expect.poll(async () => (await shown(page)).lines).toContain(`90-94 ${word} 90`);
    const { lines } = await shown(page);
    expect(new Set(lines).size).toBe(lines.length);
    // Between two of them.
    await jump(page, 47);
    await expect.poll(() => active(page)).toEqual([]);
  }
});

test("the choice of subtitles is kept, also one from the browser's own menu", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [withChoices(outputDir)]);
  // With German sound the server shows the forced ones by itself.
  const german = { "playback.sound_language": "de" };
  await app.changeMySettings(german);
  // As Safari does while a film loads.
  await page.addInitScript(() => {
    addEventListener(
      "loadedmetadata",
      ({ target }) => {
        for (const track of (target as HTMLVideoElement).textTracks) track.mode = "disabled";
        (target as HTMLVideoElement).textTracks.dispatchEvent(new Event("change"));
      },
      true,
    );
  });
  const kept = async () => (await app.getMySettings()).data as Record<string, unknown>;
  await page.goto(`/play/${ids["Harbour"]}`);
  // What the server picked is shown, and isn't a choice of the person.
  await expect.poll(async () => (await shown(page)).lines[0]).toBe("0-4 Second 0");
  expect((await shown(page)).tracks).toEqual(["German · forced"]);
  await openPanel(page);
  await expect(choice(page, "Sound", /German/)).toBeChecked();
  await expect(choice(page, "Subtitles", /forced/)).toBeChecked();
  expect(await kept()).toEqual(german);

  await choice(page, "Subtitles", /hard of hearing/).click();
  await expect.poll(kept).toEqual({ ...german, "playback.subtitle_language": "en" });
  await expect.poll(async () => (await shown(page)).tracks).toEqual(["English · for the hard of hearing"]);

  /** As the menu of the browser's player does. None: off. */
  const inMenu = (label?: string) =>
    video(page).evaluate((node: HTMLVideoElement, label) => {
      for (const track of node.textTracks) track.mode = track.label === label ? "showing" : "disabled";
    }, label);
  await inMenu();
  await expect(choice(page, "Subtitles", "Off")).toBeChecked();
  await expect.poll(kept).toEqual(german);
  await inMenu("English");
  await expect(choice(page, "Subtitles", "English").first()).toBeChecked();
  await expect.poll(kept).toEqual({ ...german, "playback.subtitle_language": "en" });
  await expect.poll(async () => (await shown(page)).lines[0]).toBe("0-4 Second 0");
  expect((await shown(page)).tracks).toEqual(["English"]);
  // Whoever wants only the forced ones doesn't want all of them the next time.
  await choice(page, "Subtitles", /forced/).click();
  await expect.poll(kept).toEqual(german);
});

test("the browser's own track for subtitles in the file is no second one", async ({ page, own }, { outputDir }) => {
  const app = await begin(own, page);
  const file = filmWithOneSound(outputDir, 100);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", file }]);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await openPanel(page);
  await expect(choice(page, "Subtitles", "Off")).toBeChecked();
  // As someone does in the menu of the browser's player. Only Safari has such a track.
  const isOwn = await video(page).evaluate((node: HTMLVideoElement) => {
    const track = [...node.textTracks].find(({ label }) => !label);
    if (track) track.mode = "showing";
    return !!track;
  });
  if (!isOwn) await choice(page, "Subtitles", "English").first().click();
  await expect(choice(page, "Subtitles", "English").first()).toBeChecked();
  await expect.poll(async () => (await shown(page)).tracks).toEqual(["English"]);
  await expect.poll(async () => (await shown(page)).lines).toContain("90-94 Second 90");
  await choice(page, "Subtitles", "Off").click();
  await expect.poll(async () => (await shown(page)).tracks).toEqual([]);
});

test("subtitles that the server can't read say so, and those of a pass that ended go on with the next", async ({
  page,
  own,
}, { outputDir }) => {
  const app = await begin(own, page);
  const film = withChoices(outputDir);
  const ids = await own.addFilms(app, "Films", [
    { ...film, beside: { ...film.beside, ".fr.srt": "no subtitles" } },
  ]);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await openPanel(page);
  await choice(page, "Subtitles", "French").click();
  await expect(problem(page)).toHaveText("The server can't read these subtitles.");
  await expect(video(page)).toBeVisible();
  await choice(page, "Subtitles", "Off").click();
  await expect(problem(page)).toHaveCount(0);

  await jump(page, 30);
  await expect.poll(() => now(page)).toBeGreaterThanOrEqual(30);
  const old = await video(page).getAttribute("src");
  own.change((db) => db.run("UPDATE playbacks SET pass_made_at = 0"));
  await choice(page, "Subtitles", /Notes/).click();
  await expect.poll(async () => (await shown(page)).lines).toContain("90-94 Note 90");
  await expect(video(page)).not.toHaveAttribute("src", old!);
  await canPlay(page);
  expect(await now(page)).toBeGreaterThanOrEqual(30);
  await expect(choice(page, "Subtitles", /Notes/)).toBeChecked();
});

/** Which sound the server says is heard, for each playback session that this page starts from here on. */
function listenToSounds(page: Page) {
  const heard: PlaybackPass["sound"][] = [];
  page.on("response", async (answer) => {
    if (answer.request().method() === "POST" && answer.url().endsWith("/v1/me/playback"))
      heard.push(((await answer.json()) as PlaybackPass).sound);
  });
  return heard;
}

test("a picked sound plays, also when the film starts again after an admin stopped it", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [withChoices(outputDir)]);
  await watch(app, ids["Harbour"]!, 50_000);
  const asked = listenToStarts(page);
  const heard = listenToSounds(page);
  await page.goto(`/play/${ids["Harbour"]}?from=start`);
  await canPlay(page);
  await openPanel(page);
  const src = await video(page).getAttribute("src");
  await choice(page, "Sound", /German/).click();
  await expect(video(page)).not.toHaveAttribute("src", src!);
  await canPlay(page);
  const before = await now(page);
  expect(before).toBeLessThan(40);
  await expect.poll(() => now(page)).toBeGreaterThan(before + 1);

  // Not because it is what the server picks by itself.
  await expect.poll(async () => (await app.getMySettings()).data).toEqual({ "playback.sound_language": "de" });
  await app.changeMySettings({ "playback.sound_language": null });
  const [playback] = (await app.listPlayback()).data as { id: string }[];
  await app.stopAnyPlayback(playback!.id);
  await jump(page, 80);
  await expect(problem(page)).toHaveText("An admin stopped this film.", { timeout: 30_000 });
  // The first try goes wrong, which is no reason to forget the sound.
  await page.route("**/v1/me/playback", (route) => route.abort(), { times: 1 });
  await button(page, "Go on from here").click();
  await expect(problem(page)).toContainText("The server doesn't answer.");
  await button(page, "Try again").click();
  await expect.poll(() => now(page), { timeout: 30_000 }).toBeGreaterThan(80.5);
  expect(heard).toEqual([1, 2, 2]);
  const title_id = ids["Harbour"]!;
  expect(asked).toEqual([
    { title_id, from_start: true },
    { title_id, sound: 2 },
    // The beginning was only asked for once.
    { title_id, from_start: false, sound: 2 },
    { title_id, from_start: false, sound: 2 },
  ]);
});

test("the next film has the languages that someone picked in this one", async ({ page, own }, { outputDir }) => {
  test.slow();
  const app = await begin(own, page);
  const films = [withChoices(outputDir), withChoices(outputDir, "Meadow")];
  const ids = await own.addFilms(app, "Films", films);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await openPanel(page);
  await choice(page, "Subtitles", "English").first().click();
  await choice(page, "Sound", /German/).click();
  await expect
    .poll(async () => (await app.getMySettings()).data)
    .toEqual({ "playback.sound_language": "de", "playback.subtitle_language": "en" });

  const heard = listenToSounds(page);
  await page.goto(`/play/${ids["Meadow"]}`);
  await canPlay(page);
  await openPanel(page);
  await expect(choice(page, "Sound", /German/)).toBeChecked();
  await expect(choice(page, "Subtitles", "English").first()).toBeChecked();
  await expect.poll(async () => (await shown(page)).tracks).toEqual(["English"]);
  await expect.poll(async () => (await shown(page)).lines).toContain("90-94 Second 90");
  expect(heard).toEqual([2]);
  const before = await now(page);
  await expect.poll(() => now(page)).toBeGreaterThan(before + 1);
});

test("sounds and subtitles are in order and say each thing once, and those that read the same get numbers", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  const sound = { language: "en", title: null, channels: 2, is_commentary: false };
  const subtitle = { language: "en", title: null, is_forced: false, is_for_deaf: false };
  await offer(page, {
    sounds: [
      { ...sound, index: 1 },
      { ...sound, index: 2 },
      { ...sound, index: 3, channels: 6 },
      { ...sound, index: 9, title: "Stereo" },
      { ...sound, index: 10, title: "AC-3 5.1 (Surround)", channels: 6 },
    ],
    subtitles: [
      { ...subtitle, id: "11", language: null, title: "Signs" },
      { ...subtitle, id: "12", language: "es", title: "Latin America" },
      { ...subtitle, id: "13", language: "de" },
      { ...subtitle, id: "14", language: "en-GB" },
      { ...subtitle, id: "4" },
      { ...subtitle, id: "5", title: "English" },
      { ...subtitle, id: "6", is_forced: true },
      { ...subtitle, id: "7", is_forced: true },
      { ...subtitle, id: "15", title: "English (SDH)", is_for_deaf: true },
      // The browser throws for this one.
      { ...subtitle, id: "8", language: "e" },
    ],
  });
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await openPanel(page);
  await expect(panel(page).locator("label")).toHaveText([
    "English stereo",
    "English 2 stereo",
    "English 5.1",
    "English 3 stereo",
    "English AC-3 5.1 (Surround)",
    "Off",
    "English",
    "English 2",
    "English forced",
    "English 2 forced",
    "English for the hard of hearing",
    "British English",
    "e",
    "German",
    "Spanish Latin America",
    "Unknown language Signs",
  ]);
  const inMenu = await video(page).evaluate((node: HTMLVideoElement) =>
    [...node.textTracks].map(({ label }) => label),
  );
  expect(inMenu).toEqual([
    "English",
    "English 2",
    "English · forced",
    "English 2 · forced",
    "English · for the hard of hearing",
    "British English",
    "e",
    "German",
    "Spanish · Latin America",
    "Unknown language · Signs",
  ]);
});

test.describe("with fingers too", () => {
  test.use({ hasTouch: true });

  test("a press beside what is open over the film closes that, and does nothing else", async ({
    page,
    own,
  }, { outputDir }) => {
    const app = await begin(own, page);
    const ids = await own.addFilms(app, "Films", [withChoices(outputDir)]);
    await page.goto(`/play/${ids["Harbour"]}`);
    await canPlay(page);
    await pause(page);
    const before = await now(page);
    const { width, height } = (await video(page).boundingBox())!;
    // On the picture, and on the player's own button to play.
    for (const [x, y] of [
      [0.3 * width, 0.5 * height],
      [0.02 * width, 0.96 * height],
    ] as const) {
      for (const press of [() => page.mouse.click(x, y), () => page.touchscreen.tap(x, y)]) {
        await openPanel(page);
        await expect(panel(page)).toBeVisible();
        await press();
        await expect(panel(page)).toBeHidden();
        // The keys are for the film again.
        await expect(video(page)).toBeFocused();
        await expect(video(page)).toHaveJSProperty("paused", true);
        expect(await now(page)).toBe(before);
      }
    }
    // Closed in another way, nothing is in between any more.
    await openPanel(page);
    await page.keyboard.press("Escape");
    await expect(page.locator(".cover")).toHaveCount(0);
    await page.mouse.click(0.3 * width, 0.5 * height);
    await expect(video(page)).toHaveJSProperty("paused", false);
  });
});

test("another sound goes on from the same place, and a refused one leaves the old one", async ({
  page,
  own,
}, { outputDir }) => {
  test.slow();
  own.settings["RUSTFIN_PLAYBACK__CONVERSIONS"] = "2";
  await own.startAgain();
  const app = await begin(own, page);
  const films = [withChoices(outputDir), withChoices(outputDir, "Meadow")];
  const ids = await own.addFilms(app, "Films", films);
  const asked = listenToStarts(page);
  const told = listen(page);
  const playing = async () => ((await app.listPlayback()).data as { id: string }[]).map(({ id }) => id);
  const kept = async () => (await app.getMySettings()).data;
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await jump(page, 30);
  await canPlay(page);
  await pause(page);
  const [first] = await playing();
  await openPanel(page);
  await expect(choice(page, "Sound", /5\.1/)).toBeChecked();
  // The server would pick others, also with the other sound.
  await choice(page, "Subtitles", /hard of hearing/).click();

  // Another device has all the other places, also those that are only there to change the sound.
  const others: string[] = [];
  for (const sound of [1, 2, 3]) {
    const other = await app.startPlayback({ title_id: ids["Meadow"]!, sound });
    if (other.status !== 201) throw new Error(other.data.error);
    others.push(other.data.id);
  }
  await choice(page, "Sound", /German/).click();
  await expect(problem(page)).toContainText("the server is converting as many as it can at once");
  for (const other of others) expect((await app.stopPlayback(other, {})).status).toBe(204);
  await expect(choice(page, "Sound", /5\.1/)).toBeChecked();
  expect(await playing()).toEqual([first]);
  await expect(video(page)).toBeVisible();
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  await expectAccessible(page);

  const src = await video(page).getAttribute("src");
  await choice(page, "Sound", /German/).click();
  await expect(video(page)).not.toHaveAttribute("src", src!);
  await canPlay(page);
  await expect(problem(page)).toHaveCount(0);
  await expect(choice(page, "Sound", /German/)).toBeChecked();
  // Still paused, at the same place, with the subtitles that were chosen.
  await expect(video(page)).toHaveJSProperty("paused", true);
  expect(Math.abs((await now(page)) - 30)).toBeLessThan(1);
  await expect(choice(page, "Subtitles", /hard of hearing/)).toBeChecked();
  await expect.poll(async () => (await shown(page)).tracks).toEqual(["English · for the hard of hearing"]);
  await expect.poll(playing).toHaveLength(1);
  expect(await playing()).not.toEqual([first]);
  expect(asked.map(({ sound }) => sound)).toEqual([undefined, 2, 2]);
  await expect.poll(kept).toEqual({ "playback.sound_language": "de", "playback.subtitle_language": "en" });

  // The last one of two counts, and nothing of the first is left. While it plays.
  await video(page).evaluate((node: HTMLVideoElement) => void node.play());
  await expect.poll(() => now(page)).toBeGreaterThan(31.5);
  const before = await playing();
  const free = await hold(page, "**/v1/me/playback");
  const one = page.waitForRequest("**/v1/me/playback");
  const at = await now(page);
  await choice(page, "Sound", /5\.1/).click();
  await one;
  // Before that, or the server would take the next place for older than the one that the old session saved.
  expect(told.places.at(-1)).toBeGreaterThan(1000 * (at - 1));
  const two = page.waitForRequest("**/v1/me/playback");
  await choice(page, "Sound", /commentary/).click();
  await expect(page.getByText("Changing the sound…")).toBeVisible();
  await two;
  free();
  await expect(page.getByText("Changing the sound…")).toHaveCount(0);
  await expect(choice(page, "Sound", /commentary/)).toBeChecked();
  await expect.poll(playing).toHaveLength(1);
  expect(await playing()).not.toEqual(before);
  await expect(video(page)).toHaveJSProperty("paused", false);
  await expect.poll(() => now(page)).toBeGreaterThan(32);
  // It is saved when someone leaves right after.
  await jump(page, 45);
  await expect.poll(() => now(page)).toBeGreaterThan(45);
  await leave(page);
  await expect(title(page)).toHaveText("Harbour");
  await expect
    .poll(async () => (await progressOf(app, ids["Harbour"]!))?.position_ms)
    .toBeGreaterThanOrEqual(45_000);
  await expect.poll(() => told.stops.at(-1)).toMatch(/^\d+$/);
});

test("a film without a choice has no button for one, and one with only pictures says so", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await expect(button(page, "Sound and subtitles")).toHaveCount(0);
  await offer(page, { has_picture_subtitles: true });
  await page.reload();
  await openPanel(page);
  await expect(panel(page)).toContainText("The subtitles of this film are pictures, as on a disc.");
  await expect(panel(page).getByRole("radio")).toHaveCount(0);
  await expectAccessible(page);
});

for (const [size, layout] of [
  [{ width: 320, height: 568 }, "normal"],
  [PHONE, "normal"],
  [COMPUTER, "normal"],
  [TV, "tv"],
] as const) {
  test(`the row, a started film and the panel fit at ${size.width} px, ${layout} layout`, async ({
    page,
    own,
  }, { outputDir }) => {
    test.slow();
    const app = await begin(own, page);
    const long = "A Very Long Name That Goes On And On Until Nobody Can Read It Any More";
    const names = [long, "Harbour", "Meadow", "Night Train", "The Lamp", "Rain", "Tea", "Two Boats", "Wind"];
    const films = names.map((name, i) => ({
      name,
      year: 1990 + i,
      ...(i ? { seconds: 200 } : withChoices(outputDir, name)),
      poster: i % 3 ? PICTURE : "color=white",
      backdrop: PICTURE,
    }));
    const ids = await own.addFilms(app, "Films", films);
    for (const [i, name] of names.toReversed().entries())
      await watch(app, ids[name]!, 10_000 * (names.length - i));
    await page.setViewportSize(size);
    const check = async () => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(size.width);
      await expectAccessible(page);
      for (const stop of await page.locator("a:visible, button:visible, label:visible").all())
        expect((await stop.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    };
    await page.goto(`/?layout=${layout}`);
    await expect(row(page).getByRole("link")).toHaveCount(names.length);
    await expect(row(page).locator("img").first()).toBeVisible();
    await check();
    if (layout === "tv") {
      await expect(row(page).getByRole("link").first()).toBeFocused();
      expect((await reachedByArrows(page)).size).toBe(await page.locator("a, button, input").count());
    }

    await page.goto(`/film/${ids[long]}`);
    await expect(link(page, "Carry on at 0:10")).toBeVisible();
    await check();

    await page.goto(`/play/${ids[long]}`);
    await canPlay(page);
    await pause(page);
    if (layout === "tv") {
      // From the film to the panel, a choice in it, and out again, with a remote.
      await expect(video(page)).toBeFocused();
      await page.keyboard.press("ArrowUp");
      await page.keyboard.press("ArrowRight");
      await expect(button(page, "Sound and subtitles")).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(panel(page)).toBeVisible();
      await page.keyboard.press("ArrowDown");
      await expect(choice(page, "Sound", /5\.1/)).toBeFocused();
      // The film with the other sound doesn't take the focus.
      const src = await video(page).getAttribute("src");
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");
      await expect(video(page)).not.toHaveAttribute("src", src!);
      await canPlay(page);
      await expect(choice(page, "Sound", /German/)).toBeFocused();
      for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowDown");
      await expect(choice(page, "Subtitles", "English").first()).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(choice(page, "Subtitles", "English").first()).toBeChecked();
    } else await openPanel(page);
    await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
    await check();
    await choice(page, "Subtitles", /Notes/).scrollIntoViewIfNeeded();
    await expect(choice(page, "Subtitles", /Notes/)).toBeInViewport();
    // The same with text twice as large.
    if (layout === "tv") return;
    await page.evaluate(() => document.documentElement.style.setProperty("font-size", "200%"));
    await choice(page, "Subtitles", /Notes/).scrollIntoViewIfNeeded();
    await expect(choice(page, "Subtitles", /Notes/)).toBeInViewport();
    for (const address of ["/", `/film/${ids[long]}`]) {
      await page.goto(address);
      await page.evaluate(() => document.documentElement.style.setProperty("font-size", "200%"));
      await expect(title(page)).toBeVisible();
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(size.width);
    }
  });
}
