// Carrying on with a film, its subtitles and its sounds, against a real server with small test films. The server's
// answers that only the next parts of this piece give are made up here: see `offer`.
import { expect, type Page } from "@playwright/test";
import type { Account, Client, Library, NewPlayback, PlaybackPass, TitleDetails } from "@rustfin/toolkit";
import {
  button,
  COMPUTER,
  dealtWith,
  expectAccessible,
  filmToConvert,
  hold,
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
  await link(other, "Back").click();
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
  await link(other, "Back").click();
  await expect(link(other, /^Carry on at 0:2\d$/)).toBeFocused();
  await other.close();

  // Seen to the end.
  await page.goto(`/play/${id}`);
  await canPlay(page);
  await jump(page, 59);
  await expect.poll(async () => (await progressOf(app, id))?.is_watched).toBe(true);
  await link(page, "Back").click();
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
  await link(page, "Back").click();
  await expect.poll(() => told.stops).toEqual([null]);
  film();
  await page.unroute("**/s/*/video");

  await link(page, /Carry on/).click();
  await canPlay(page);
  await pause(page);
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
  await link(page, "Back").click();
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
  // That a library goes says that something changed.
  const change = async () => {
    const added = await own.addLibrary(app, "Other");
    const { id } = added.data as { id: string };
    expect((await app.removeLibrary(id)).status).toBe(204);
  };
  for (const is_watched of [true, false]) {
    // Each move is of whole pixels in some browsers.
    const before = await top();
    if (is_watched) await app.setWatched(ids["Film 07"]!, { is_watched });
    else await watch(app, ids["Film 07"]!, 40_000);
    await change();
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

const SOUNDS = [
  { index: 1, language: "en", title: "English", channels: 6, is_commentary: false },
  { index: 2, language: "de", title: null, channels: 2, is_commentary: false },
  { index: 3, language: "en", title: "The director", channels: 1, is_commentary: true },
];
const plain = { title: null, is_forced: false, is_for_deaf: false };
const SUBTITLES = [
  { ...plain, id: "4", language: "en" },
  { ...plain, id: "5", language: "en", is_for_deaf: true },
  { ...plain, id: "6", language: "de", title: "Signs", is_forced: true },
  { ...plain, id: "beside", language: null, title: "<b>Notes</b>" },
];

/**
 * Answers as if every film had these sounds and subtitles, and as if the server could play the other sounds. Returns
 * what the page asked for. `refuse` a sound with what it returns.
 */
async function offer(page: Page, change: Partial<PlaybackPass> = {}, refuse?: () => string | undefined) {
  const asked: NewPlayback[] = [];
  await page.route("**/v1/me/playback", async (route) => {
    const { sound, ...rest } = route.request().postDataJSON() as NewPlayback;
    asked.push({ sound, ...rest });
    const message = sound != null && refuse?.();
    if (message)
      return route.fulfill({ status: 409, json: { error: "too_many_conversions", message } });
    const answer = await route.fetch({ postData: JSON.stringify(rest) });
    const more = { sounds: SOUNDS, sound: sound ?? 1, subtitles: SUBTITLES, subtitle: null };
    await route.fulfill({ response: answer, json: { ...(await answer.json()), ...more, ...change } });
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
const openPanel = (page: Page) => button(page, "Sound and subtitles").click();
const choice = (page: Page, list: string, name: string | RegExp) =>
  panel(page).getByRole("group", { name: list }).getByRole("radio", { name });

test("subtitles come in pieces, follow a jump and a broken connection, and no line is there twice", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await offer(page);
  await holdLines(page);
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await pause(page);
  expect(await askedLines(page)).toEqual([]);
  await openPanel(page);
  await expect(panel(page).getByRole("radio")).toHaveCount(3 + 1 + 4);
  await expect(panel(page).locator("label")).toHaveText([
    "English 5.1",
    "German stereo",
    "English The director · commentary · mono",
    "Off",
    "English",
    "English for the hard of hearing",
    "German Signs · forced",
    "Unknown language <b>Notes</b>",
  ]);
  await expect(choice(page, "Subtitles", "Off")).toBeChecked();
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  await expectAccessible(page);

  await choice(page, "Subtitles", "English").first().click();
  await expect.poll(() => askedLines(page)).toEqual(["4 from 0"]);
  await answer(page, "send", "WEBVTT\n\n00:01.000 --> 00:02.5");
  await answer(page, "send", "00\n<i>One</i>\n");
  // Without waiting for what comes after it.
  await expect.poll(() => shown(page)).toEqual({ tracks: ["English"], lines: ["1-2.5 <i>One</i>"] });
  await answer(page, "send", "and a half\n\n00:20.000 --> 00:22.000\nTwo\n");
  const lines = ["1-2.5 <i>One</i>\nand a half", "20-22 Two"];
  await expect.poll(async () => (await shown(page)).lines).toEqual(lines);

  // A jump to what is there asks for nothing, and one further on begins there.
  await jump(page, 15);
  await canPlay(page);
  await jump(page, 40);
  await expect.poll(() => askedLines(page)).toEqual(["4 from 0, let go", "4 from 40"]);
  // A line that is still shown there comes again, with a time that is a little different.
  await answer(page, "send", "WEBVTT\n\n00:20.001 --> 00:22.000\nTwo\n\n00:39.000 --> 00:44.000\nThree\n");
  await expect.poll(async () => (await shown(page)).lines).toEqual(["20.001-22 Two", "39-44 Three"]);
  const active = () =>
    video(page).evaluate((node: HTMLVideoElement) =>
      [...node.textTracks].flatMap(({ activeCues }) => [...(activeCues ?? [])].map((cue) => (cue as VTTCue).text)),
    );
  await expect.poll(active).toEqual(["Three"]);

  await jump(page, 41);
  await canPlay(page);
  await answer(page, "cut");
  await expect
    .poll(() => askedLines(page))
    .toEqual(["4 from 0, let go", "4 from 40", "4 from 41"]);
  await answer(page, "send", "WEBVTT\n\n00:39.000 --> 00:44.000\nThree\n");
  await answer(page, "end");
  await expect.poll(async () => (await shown(page)).lines).toEqual(["39-44 Three"]);
  // All of it is there.
  await jump(page, 55);
  await canPlay(page);
  expect(await askedLines(page)).toHaveLength(3);
  // Nothing of it is on the page.
  expect(await page.content()).not.toContain("Three");

  await choice(page, "Subtitles", "Off").click();
  await expect.poll(() => shown(page)).toEqual({ tracks: [], lines: [] });
  await expect(problem(page)).toHaveCount(0);
});

test("the choice of subtitles is kept for the next film, also one from the browser's own menu", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await offer(page, { subtitle: "6" });
  await page.route("**/s/*/subtitles/*", (route) =>
    route.fulfill({
      contentType: "text/vtt",
      body: "WEBVTT\n\n00:01.000 --> 00:59.000\nHello\n",
    }),
  );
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
  await expect
    .poll(() => shown(page))
    .toEqual({ tracks: ["German · Signs · forced"], lines: ["1-59 Hello"] });
  await openPanel(page);
  await expect(choice(page, "Subtitles", /Signs/)).toBeChecked();
  expect(await kept()).toEqual({});

  await choice(page, "Subtitles", /hard of hearing/).click();
  await expect.poll(kept).toEqual({ "playback.subtitle_language": "en" });
  await expect.poll(async () => (await shown(page)).tracks).toEqual(["English · for the hard of hearing"]);

  /** As the menu of the browser's player does. None: off. */
  const inMenu = (label?: string) =>
    video(page).evaluate((node: HTMLVideoElement, label) => {
      for (const track of node.textTracks) track.mode = track.label === label ? "showing" : "disabled";
    }, label);
  await inMenu();
  await expect(choice(page, "Subtitles", "Off")).toBeChecked();
  await expect.poll(kept).toEqual({});
  await inMenu("English");
  await expect(choice(page, "Subtitles", "English").first()).toBeChecked();
  await expect.poll(kept).toEqual({ "playback.subtitle_language": "en" });
  await expect.poll(() => shown(page)).toEqual({ tracks: ["English"], lines: ["1-59 Hello"] });
  // Whoever wants only the forced ones doesn't want all of them the next time.
  await choice(page, "Subtitles", /Signs/).click();
  await expect.poll(kept).toEqual({});
});

test("subtitles that the server can't read say so, and those of a pass that ended go on with the next", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  await offer(page);
  // The server of this step has none to send, and says so with a 404.
  await page.goto(`/play/${ids["Harbour"]}`);
  await canPlay(page);
  await openPanel(page);
  await choice(page, "Subtitles", /German/).click();
  await expect(problem(page)).toHaveText("The server can't read these subtitles.");
  await expect(video(page)).toBeVisible();
  await choice(page, "Subtitles", "Off").click();
  await expect(problem(page)).toHaveCount(0);

  await jump(page, 30);
  await expect.poll(() => now(page)).toBeGreaterThanOrEqual(30);
  const old = await video(page).getAttribute("src");
  own.change((db) => db.run("UPDATE playbacks SET pass_made_at = 0"));
  await page.route("**/s/*/subtitles/*", (route) =>
    route.request().url().includes(old!.split("/")[2]!)
      ? route.fulfill({ status: 404, json: { error: "not_found", message: "" } })
      : route.fulfill({ body: "WEBVTT\n\n00:01.000 --> 00:59.000\nHello\n" }),
  );
  // The new pass is of the real server, which says what this film has. That is nothing.
  await page.route("**/v1/me/playback/*/pass", async (route) => {
    const answer = await route.fetch();
    const more = { sounds: SOUNDS, sound: 1, subtitles: SUBTITLES, subtitle: null };
    await route.fulfill({ response: answer, json: { ...(await answer.json()), ...more } });
  });
  await choice(page, "Subtitles", /German/).click();
  await expect.poll(async () => (await shown(page)).lines).toEqual(["1-59 Hello"]);
  await canPlay(page);
  expect(await now(page)).toBeGreaterThanOrEqual(30);
  await expect(choice(page, "Subtitles", /German/)).toBeChecked();
});

test("another sound goes on from the same place, and a refused one leaves the old one", async ({
  page,
  own,
}) => {
  const app = await begin(own, page);
  const ids = await own.addFilms(app, "Films", [{ name: "Harbour", seconds: 60 }]);
  let message: string | undefined;
  const asked = await offer(page, {}, () => message);
  await page.route("**/s/*/subtitles/*", (route) => route.fulfill({ body: "WEBVTT\n" }));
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
  await choice(page, "Subtitles", /German/).click();

  message = "The server converts as many films as it can right now. Try again in a while.";
  await choice(page, "Sound", /German/).click();
  await expect(problem(page)).toHaveText(message);
  await expect(choice(page, "Sound", /5\.1/)).toBeChecked();
  expect(await playing()).toEqual([first]);
  await expect(video(page)).toBeVisible();
  await expect(page.locator(".bar")).toHaveCSS("opacity", "1");
  await expectAccessible(page);

  message = undefined;
  const src = await video(page).getAttribute("src");
  await choice(page, "Sound", /German/).click();
  await expect(video(page)).not.toHaveAttribute("src", src!);
  await canPlay(page);
  await expect(problem(page)).toHaveCount(0);
  await expect(choice(page, "Sound", /German/)).toBeChecked();
  // Still paused, at the same place, with the subtitles that were chosen.
  await expect(video(page)).toHaveJSProperty("paused", true);
  expect(Math.abs((await now(page)) - 30)).toBeLessThan(1);
  await expect(choice(page, "Subtitles", /German/)).toBeChecked();
  await expect.poll(playing).toHaveLength(1);
  expect(await playing()).not.toEqual([first]);
  expect(asked.map(({ sound }) => sound)).toEqual([undefined, 2, 2]);
  await expect.poll(kept).toEqual({ "playback.sound_language": "de" });

  // The last one of two counts, and nothing of the first is left. While it plays.
  await video(page).evaluate((node: HTMLVideoElement) => void node.play());
  await expect.poll(() => now(page)).toBeGreaterThan(31.5);
  const before = await playing();
  const count = told.places.length;
  const free = await hold(page, "**/v1/me/playback");
  const one = page.waitForRequest("**/v1/me/playback");
  await choice(page, "Sound", /5\.1/).click();
  await one;
  // Before that, or the server would take the next place for older than the one that the old session saved.
  expect(told.places).toHaveLength(count + 1);
  const two = page.waitForRequest("**/v1/me/playback");
  await choice(page, "Sound", /director/).click();
  await expect(page.getByText("Changing the sound…")).toBeVisible();
  await two;
  free();
  await expect(page.getByText("Changing the sound…")).toHaveCount(0);
  await expect(choice(page, "Sound", /director/)).toBeChecked();
  await expect.poll(playing).toHaveLength(1);
  expect(await playing()).not.toEqual(before);
  await expect(video(page)).toHaveJSProperty("paused", false);
  await expect.poll(() => now(page)).toBeGreaterThan(32);
  // It is saved when someone leaves right after.
  await jump(page, 45);
  await expect.poll(() => now(page)).toBeGreaterThan(45);
  await link(page, "Back").click();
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
  await offer(page, { sounds: SOUNDS.slice(0, 1), subtitles: [], has_picture_subtitles: true });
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
  }) => {
    test.slow();
    const app = await begin(own, page);
    const long = "A Very Long Name That Goes On And On Until Nobody Can Read It Any More";
    const names = [long, "Harbour", "Meadow", "Night Train", "The Lamp", "Rain", "Tea", "Two Boats", "Wind"];
    const films = names.map((name, i) => ({
      name,
      year: 1990 + i,
      seconds: 200,
      poster: i % 3 ? PICTURE : "color=white",
      backdrop: PICTURE,
    }));
    const ids = await own.addFilms(app, "Films", films);
    for (const [i, name] of names.toReversed().entries())
      await watch(app, ids[name]!, 20_000 * (names.length - i));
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
    await expect(link(page, "Carry on at 0:20")).toBeVisible();
    await check();

    await offer(page);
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
      for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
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
