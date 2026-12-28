// What the tests in this folder share: the real program on a folder of its own, and a page that may not complain.
import { AxeBuilder } from "@axe-core/playwright";
import { type Browser, expect, type Locator, type Page, test as base } from "@playwright/test";
import { type Client, createClient } from "@rustfin/toolkit";
import { Database } from "bun:sqlite";
import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { createServer, request as send, type Server as Proxy } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { extname, join } from "node:path";

const root = join(import.meta.dirname, "../..");
const program = join(root, "target/debug/rustfin");
export const ffmpeg = join(root, "target/ffmpeg/ffmpeg");

/** The first admin. */
export const ALEX = { name: "alex", password: "seven green lamps by the harbour" };
/** A regular user. */
export const ROBIN = { name: "robin", password: "blue kettle sails" };

/** A film for `Server.addFilms`. */
export type Film = {
  /** As the server reads it in the file's name, or `addFilms` never finds it. */
  name: string;
  year?: number;
  part?: number;
  seconds?: number;
  /** Not a video at all. */
  isBroken?: boolean;
  /** This file, in place of a test pattern that every browser plays. */
  file?: string;
  age?: number;
  description?: string;
  /** Files with subtitles beside it: what their names say after the film's, and their text. */
  beside?: Record<string, string>;
  /** Pictures for it, as FFmpeg draws them or from a file. */
  poster?: string;
  backdrop?: string;
};

/** An episode for `Server.addSeries`. */
export type Episode = Pick<Film, "seconds" | "file" | "description"> & {
  /** Its picture. */
  still?: string;
};

/** What would come from TMDb about a series. */
export type AboutSeries = Pick<Film, "year" | "age" | "description" | "poster" | "backdrop"> & {
  lastYear?: number;
};

const HAVE_PICTURES = `SELECT count(*) AS count FROM titles
  WHERE library_id = ? AND poster IS NOT NULL AND backdrop IS NOT NULL`;

/** A picture that FFmpeg draws, for `Film`. */
export const PICTURE = "gradients=c0=0x3a2030:c1=0x9a5a30:nb_colors=2:x0=0:y0=0:x1=800:y1=800";

/** Runs the FFmpeg of the tests. */
export function runFfmpeg(...args: string[]) {
  const { status, stderr } = spawnSync(ffmpeg, ["-v", "error", "-nostdin", "-y", ...args]);
  if (status) throw new Error(`FFmpeg failed: ${stderr}`);
}

/**
 * A film that no browser gets as it is: HEVC with AC-3 in an MKV. The picture is eight stripes, white for the
 * ones of the second it belongs to as a binary number, the lowest on the left.
 */
export function filmToConvert(folder: string, seconds: number) {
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

/** SubRip that shows from every tenth second on, for four seconds, which second it is. */
export const linesUpTo = (seconds: number, word = "Second") =>
  Array.from({ length: Math.floor(seconds / 10) }, (_, i) => {
    const at = (second: number) => `${new Date(1000 * second).toISOString().slice(11, 19)},000`;
    return `${i + 1}\n${at(10 * i)} --> ${at(10 * i + 4)}\n${word} ${10 * i}\n`;
  }).join("\n");

/**
 * A film that is only converted because it has more than one sound: English with six channels, German, and a
 * commentary in English. Then subtitles, with `linesUpTo`: English, English for the hard of hearing, and German forced
 * ones.
 */
export function filmWithChoices(folder: string, seconds: number) {
  mkdirSync(folder, { recursive: true });
  const path = join(folder, "choices.mp4");
  const lines = join(folder, "lines.srt");
  writeFileSync(lines, linesUpTo(seconds));
  runFfmpeg(
    ...["-f", "lavfi", "-i", `testsrc2=s=320x180:r=10:d=${seconds}`],
    ...["-f", "lavfi", "-i", `sine=d=${seconds}`, "-i", lines],
    ...[0, 1, 1, 1, 2, 2, 2].flatMap((input) => ["-map", `${input}`]),
    ...["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "10"],
    ...["-c:a", "aac", "-aac_coder", "fast", "-ar", "24000"],
    ...["-ac:a:0", "6", "-ac:a:1", "2", "-ac:a:2", "1", "-disposition:a:2", "comment"],
    ...["eng", "ger", "eng"].flatMap((is, i) => [`-metadata:s:a:${i}`, `language=${is}`]),
    ...["-c:s", "mov_text", "-disposition:s:1", "hearing_impaired", "-disposition:s:2", "forced"],
    ...["eng", "eng", "ger"].flatMap((is, i) => [`-metadata:s:s:${i}`, `language=${is}`]),
    ...["-movflags", "+faststart", path],
  );
  return path;
}

/** The same with only the first sound, so every browser gets the file itself. */
export function filmWithOneSound(folder: string, seconds: number) {
  const path = join(folder, "one.mp4");
  const from = filmWithChoices(folder, seconds);
  runFfmpeg("-i", from, ...["-map", "0:v", "-map", "0:a:0", "-map", "0:s", "-c", "copy", path]);
  return path;
}

/** Where the server is for a browser that goes through `Server.proxy()`: on plain http://, and not this machine. */
export const HOME = "http://192.168.1.2:8420";

export class Server {
  /** From the console. */
  code = "";
  readonly #folder = mkdtempSync(join(tmpdir(), "rustfin-web-"));
  /** Any free one at first, and then the same again, so an open page finds the server back. */
  #port = "0";
  #process: ChildProcess | undefined;
  #proxy: Proxy | undefined;
  /** More `RUSTFIN_` variables, for the next start. */
  settings: Record<string, string> = {};
  /** Every address a browser asked for through the proxy. */
  readonly asked: string[] = [];

  get url() {
    return `http://127.0.0.1:${this.#port}`;
  }

  get #env() {
    return {
      ...process.env,
      RUSTFIN_HTTP__ADDRESS: "127.0.0.1",
      RUSTFIN_HTTP__PORT: this.#port,
      RUSTFIN_FOLDERS__CONFIG: join(this.#folder, "config"),
      RUSTFIN_FOLDERS__CACHE: join(this.#folder, "cache"),
      RUSTFIN_FOLDERS__TRANSCODE: join(this.#folder, "transcode"),
      RUSTFIN_UPDATES__CHECK: "false",
      RUSTFIN_FFMPEG_PATH: ffmpeg,
      ...this.settings,
    };
  }

  async start() {
    if (!existsSync(program)) throw new Error("build the server first: cargo build");
    if (!existsSync(ffmpeg)) throw new Error("get FFmpeg first: scripts/ffmpeg.sh");
    if (!existsSync(join(root, "web/build/index.html")))
      throw new Error("build the web app first: bun run build");
    const started = spawn(program, { env: this.#env });
    this.#process = started;
    // Also when the tests are stopped halfway.
    process.once("exit", () => started.kill());
    let said = "";
    await new Promise<void>((resolve, reject) => {
      const read = (chunk: Buffer) => {
        said += chunk;
        this.code ||= /setup code: ([0-9A-Z-]{19})/.exec(said)?.[1] ?? "";
        const port = /is listening on http:\S+:(\d+),/.exec(said)?.[1];
        // They come through two pipes, so in any order. A later start has no new code.
        if (!port || !this.code) return;
        this.#port = port;
        resolve();
      };
      started.stdout.on("data", read);
      started.stderr.on("data", read);
      started.on("exit", () => reject(new Error(`the server did not start: ${said}`)));
    });
  }

  async stop() {
    const stopping = this.#process;
    this.#process = undefined;
    if (!stopping) return;
    const gone = new Promise((resolve) => stopping.once("exit", resolve));
    stopping.kill();
    await gone;
  }

  /** Stops and starts, so that the port stays the same when the server later starts again by itself. */
  async startAgain() {
    await this.stop();
    await this.start();
  }

  /** Where the server keeps its data. */
  get config() {
    return join(this.#folder, "config");
  }

  /** Where the folders of its libraries are. */
  get media() {
    return join(this.#folder, "media");
  }

  get backups() {
    return join(this.config, "backups");
  }

  /** Adds a library for films with an empty folder of its own. */
  addLibrary(app: Client, name: string) {
    return app.addLibrary({ name, kind: "films", folders: [this.#newFolder()] });
  }

  #newFolder() {
    const folder = join(this.media, crypto.randomUUID());
    mkdirSync(folder, { recursive: true });
    return folder;
  }

  /** Puts the files of these films in a new folder, called `Name (year).mp4`, and returns the folder. */
  makeFilms(films: Film[]) {
    const folder = this.#newFolder();
    for (const film of films) {
      const from = film.file ?? this.#video(film.seconds ?? 8);
      const year = film.year ? ` (${film.year})` : "";
      const part = film.part ? ` cd${film.part}` : "";
      const name = join(folder, `${film.name}${year}${part}`);
      const path = name + extname(from);
      if (film.isBroken) writeFileSync(path, "not a video");
      else copyFileSync(from, path);
      const beside = Object.entries(film.beside ?? {});
      for (const [rest, text] of beside) writeFileSync(name + rest, text);
      // One that was written a moment ago may still be on its way, and the server waits with it.
      for (const file of [path, ...beside.map(([rest]) => name + rest)])
        utimesSync(file, 1_600_000_000, 1_600_000_000);
    }
    return folder;
  }

  /**
   * Adds a library with these films, and waits until the server has looked through it and has taken a picture
   * from each film. What would come from TMDb, which no test can ask, is written by hand after that. Returns
   * the IDs of the films by name.
   */
  async addFilms(app: Client, library: string, films: Film[]) {
    const added = await app.addLibrary({
      name: library,
      kind: "films",
      folders: [this.makeFilms(films)],
    });
    if (added.status !== 201) throw new Error(`refused: ${added.data.error}`);
    const nameOf = ({ name, part }: { name: string; part?: number | null }) =>
      part ? `${name} ${part}` : name;
    const ids: Record<string, string> = {};
    await expect
      .poll(
        async () => {
          const listed = await app.listTitles({ library: added.data.id, limit: 200 });
          if (listed.status !== 200) throw new Error(`refused: ${listed.data.error}`);
          for (const film of listed.data.titles) ids[nameOf(film)] = film.id;
          return Object.keys(ids).sort();
        },
        { timeout: 60_000 },
      )
      .toEqual(films.map(nameOf).sort());
    // Or the picture that is on its way takes the place of the one below.
    const withPictures = films.filter(({ isBroken }) => !isBroken).length;
    await expect
      .poll(() => this.change((db) => db.query(HAVE_PICTURES).get(added.data.id)), { timeout: 60_000 })
      .toEqual({ count: withPictures });
    this.change((db) => {
      const set = db.prepare("UPDATE titles SET age_rating = ?, description = ? WHERE id = ?");
      for (const film of films) set.run(film.age ?? null, film.description ?? null, ids[nameOf(film)]!);
    });
    for (const film of films) {
      const id = ids[nameOf(film)]!;
      if (film.poster) this.#addPicture(id, "poster", film.poster, [342, 780]);
      if (film.backdrop) this.#addPicture(id, "backdrop", film.backdrop, [1280]);
    }
    return ids;
  }

  /**
   * Adds a library with these episodes, called as `Comet/Season 1/Comet S01E02 - Its name.mp4`, and returns the IDs:
   * of an episode by that, of a season by `Comet/Season 1`, and of a series by `Comet`. A video without a number is
   * one of the "Other videos". `about` is by the name of a series.
   */
  // ponytail: the server only looks for films so far. So it looks at the files as if they were some, and what is known
  // about them is written by hand. Once it finds series, only the pictures and what TMDb would say are left to write.
  async addSeries(
    app: Client,
    library: string,
    episodes: Record<string, Episode>,
    about: Record<string, AboutSeries> = {},
  ) {
    const folder = this.#newFolder();
    for (const [name, episode] of Object.entries(episodes)) {
      const path = join(folder, name);
      mkdirSync(join(path, ".."), { recursive: true });
      copyFileSync(episode.file ?? this.#video(episode.seconds ?? 8), path);
      utimesSync(path, 1_600_000_000, 1_600_000_000);
    }
    const added = await app.addLibrary({ name: library, kind: "films", folders: [folder] });
    if (added.status !== 201) throw new Error(`refused: ${added.data.error}`);
    const { id } = added.data;
    // With their pictures, or it would still be at that below.
    const isDone = `SELECT count(*) AS count FROM files JOIN titles ON titles.id = title_id
      WHERE files.library_id = ? AND poster IS NOT NULL AND backdrop IS NOT NULL`;
    await expect
      .poll(() => this.change((db) => db.query(isDone).get(id)), { timeout: 60_000 })
      .toEqual({ count: Object.keys(episodes).length });

    const ids: Record<string, string> = {};
    this.change((db) => {
      db.run("UPDATE libraries SET kind = 'series' WHERE id = ?", [id]);
      const add = db.prepare(
        `INSERT INTO titles (id, library_id, kind, name, series_id, season, episode, last_episode, sort_name,
           search_name, key, added_at, year, last_year, age_rating, description)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, lower(?4), lower(?4), ?1, 0, ?9, ?10, ?11, ?12)`,
      );
      const none = [null, null, null, null];
      for (const [path, episode] of Object.entries(episodes)) {
        const [series, file] = [path.split("/")[0]!, path.split("/").at(-1)!.replace(/\.\w+$/, "")];
        const said = /S(\d+)E(\d+)(?:E(\d+))?(?: - (.+))?$/.exec(file);
        const [season, first, last] = said
          ? [Number(said[1]), Number(said[2]), Number(said[3] ?? said[2])]
          : [null, null, null];
        const { year = null, lastYear = null, age = null, description = null } = about[series] ?? {};
        if (!ids[series]) {
          ids[series] = crypto.randomUUID();
          const known = [year, lastYear, age, description];
          add.run(ids[series], id, "series", series, null, null, null, null, ...known);
        }
        const part = path.split("/").slice(0, -1).join("/");
        const key = part === series ? `${series}/${season ?? "Other videos"}` : part;
        if (!ids[key]) {
          ids[key] = crypto.randomUUID();
          add.run(ids[key], id, "season", "", ids[series], season, null, null, ...none);
        }
        const name = said ? (said[4] ?? "") : file;
        ids[path] = crypto.randomUUID();
        const text = episode.description ?? null;
        add.run(ids[path], id, "episode", name, ids[series], season, first, last, null, null, null, text);
        db.run("UPDATE files SET title_id = ? WHERE library_id = ? AND path = ?", [
          ids[path],
          id,
          join(folder, path),
        ]);
      }
      db.run("DELETE FROM titles WHERE library_id = ? AND kind = 'film'", [id]);
    });
    for (const [path, { still }] of Object.entries(episodes))
      if (still) this.#addPicture(ids[path]!, "still", still, [300]);
    for (const [series, { poster, backdrop }] of Object.entries(about)) {
      if (poster) this.#addPicture(ids[series]!, "poster", poster, [342, 780]);
      if (backdrop) this.#addPicture(ids[series]!, "backdrop", backdrop, [1280]);
    }
    return ids;
  }

  /** Makes each one once. */
  #video(seconds: number) {
    const path = join(this.#folder, `${seconds}.mp4`);
    if (!existsSync(path)) {
      const [picture, sound] = [`testsrc2=s=320x180:r=10:d=${seconds}`, `sine=d=${seconds}`];
      const inputs = ["-f", "lavfi", "-i", picture, "-f", "lavfi", "-i", sound];
      const video = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "10"];
      runFfmpeg(...inputs, ...video, "-c:a", "aac", "-movflags", "+faststart", path);
    }
    return path;
  }

  #addPicture(id: string, name: "poster" | "backdrop" | "still", from: string, widths: number[]) {
    const folder = join(this.#folder, "cache/pictures", id);
    mkdirSync(folder, { recursive: true });
    const shape = name === "poster" ? "3/2" : "9/16";
    for (const width of widths) {
      const size = `scale=${width}:ceil(${width}*${shape}):force_original_aspect_ratio=increase,crop=${width}:ceil(${width}*${shape})`;
      const input = existsSync(from) ? ["-i", from] : ["-f", "lavfi", "-i", from];
      const path = join(folder, `${name}-test-${width}`);
      runFfmpeg(...input, "-vf", size, "-frames:v", "1", "-f", "image2", "-c:v", "mjpeg", path);
    }
    this.change((db) => db.run(`UPDATE titles SET ${name} = 'test' WHERE id = ?`, [id]));
  }

  /** Waits until the process has ended by itself. */
  async died() {
    const { exitCode, signalCode } = this.#process!;
    if (exitCode === null && signalCode === null)
      await new Promise((resolve) => this.#process!.once("exit", resolve));
    this.#process = undefined;
  }

  /** As if the database was lost, and nothing else. The server then waits for its first admin again. */
  async loseDatabase() {
    await this.stop();
    for (const ending of ["", "-wal", "-shm"])
      rmSync(join(this.config, `rustfin.db${ending}`), { force: true });
    this.code = "";
    await this.start();
  }

  /** Copies everything beside the backups to another machine, once the list of who may do what is there. */
  async takeBackupsTo(other: Server) {
    const own = () => readFileSync(join(this.config, "access-record.json"), "utf8");
    const copies = () => readdirSync(this.backups).filter((name) => name.startsWith("access-"));
    const read = (name: string) => readFileSync(join(this.backups, name), "utf8");
    await expect.poll(() => copies().map(read)).toEqual([own()]);
    cpSync(this.backups, other.backups, { recursive: true });
  }

  /** Starts a command beside the server that waits for an answer. */
  ask(...command: string[]) {
    const asking = spawn(program, command, { env: this.#env });
    process.once("exit", () => asking.kill());
    return asking;
  }

  /** Starts a proxy that leads to this server from any address, and returns where it listens. */
  async proxy() {
    this.#proxy = createServer((request, response) => {
      const { pathname, search } = new URL(request.url!, HOME);
      this.asked.push(request.url!);
      const { method, headers } = request;
      const passed = send(this.url + pathname + search, { method, headers }, (answer) => {
        response.writeHead(answer.statusCode!, answer.headers);
        answer.pipe(response);
      });
      passed.on("error", () => response.destroy());
      response.on("close", () => passed.destroy());
      request.pipe(passed);
    });
    // How Playwright's own requests go through a proxy.
    this.#proxy.on("connect", (_request, socket) => {
      const passed = connect(Number(this.#port), "127.0.0.1", () => {
        socket.write("HTTP/1.1 200 OK\r\n\r\n");
        passed.pipe(socket).pipe(passed);
      });
      passed.on("error", () => socket.destroy());
      socket.on("error", () => passed.destroy());
    });
    await new Promise<void>((resolve) => this.#proxy!.listen(0, "127.0.0.1", resolve));
    return `http://127.0.0.1:${(this.#proxy.address() as { port: number }).port}`;
  }

  async remove() {
    this.#proxy?.closeAllConnections();
    this.#proxy?.close();
    await this.stop();
    rmSync(this.#folder, { recursive: true });
  }

  /** Runs a command beside the server. */
  run(...command: string[]) {
    const { status, stderr } = spawnSync(program, command, { env: this.#env });
    expect(status, String(stderr)).toBe(0);
  }

  /** Makes the first admin, as the set-up page does. */
  async claim() {
    const reply = await createClient({ baseUrl: this.url }).setUp({ code: this.code, ...ALEX });
    expect(reply.status).toBe(200);
  }

  /** Another app, signed in as this person. */
  async app(who = ALEX): Promise<Client> {
    const reply = await createClient({ baseUrl: this.url }).createToken(who);
    if (reply.status !== 200) throw new Error(`refused: ${reply.data.error}`);
    return createClient({ baseUrl: this.url, token: reply.data.token });
  }

  /** Changes the database behind the server's back. */
  change<T>(work: (db: Database) => T): T {
    const db = new Database(join(this.#folder, "config/rustfin.db"));
    db.run("PRAGMA busy_timeout = 5000");
    try {
      return db.transaction(() => work(db))();
    } finally {
      db.close();
    }
  }

  /** As if everyone typed their password more than 15 minutes ago. */
  letTimePass() {
    this.change((db) => db.run("UPDATE sessions SET confirmed_at = 0"));
  }

  /** As if every open link was made too long ago. */
  expireLinks() {
    this.change((db) =>
      db.run(`UPDATE links SET ends_at = ${Date.now() - 1000} WHERE state = 'open'`),
    );
  }
}

export const test = base.extend<{ quiet: void }, { server: Server }>({
  /** Set up already, and shared: for tests that leave it as it is. */
  server: [
    async ({}, use) => {
      const server = new Server();
      try {
        await server.start();
        await server.claim();
        await use(server);
      } finally {
        await server.remove();
      }
    },
    { scope: "worker" },
  ],
  baseURL: ({ server }, use) => use(server.url),
  /** Fails when a page complains: a script the page policy refuses only shows up in the console. */
  quiet: [
    async ({ page, browserName }, use) => {
      const said: string[] = [];
      page.on("console", (line) => {
        // Browsers also write down every refusal of the server, which is a normal answer. So is the end of a pass.
        const isAnswer = /\/(v1|s)\//.test(line.location().url);
        // And that one header does nothing on http://, except at localhost.
        const isPlain = line.text().includes("Cross-Origin-Opener-Policy header has been ignored");
        // Firefox's number for a font that was still on its way when the page was left.
        const isLeft = line.text().includes("status=2152398850");
        if (line.type() === "error" && !isAnswer && !isPlain && !isLeft) said.push(line.text());
      });
      page.on("pageerror", ({ message }) => {
        // The same for a script. The other browsers still tell when a file is missing.
        const isLeft = message.startsWith("error loading dynamically imported module");
        if (browserName !== "firefox" || !isLeft) said.push(message);
      });
      await use();
      // A call that a test answers itself can still be under way when it ends.
      await page.unrouteAll({ behavior: "ignoreErrors" });
      expect(said).toEqual([]);
    },
    { auto: true },
  ],
});

/** For tests that change something. */
export const testAlone = test.extend<{ own: Server }>({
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

export const PHONE = { width: 390, height: 844 };
export const COMPUTER = { width: 1280, height: 800 };
export const TV = { width: 1920, height: 1080 };

export const title = (page: Page) => page.getByRole("heading", { level: 1 });

/** What a page, a dialog or a row says is wrong. Most fields have a place for it that is empty. */
export const problem = (where: Page | Locator) => where.getByRole("alert").filter({ hasText: /\S/ });

export const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
export const field = (page: Page, label: string) => page.getByLabel(label, { exact: true });
export const person = (page: Page, name: string) =>
  page.getByRole("listitem").filter({ hasText: name });

/** Another person's browser. */
export async function otherPage(browser: Browser, own: Server) {
  return (await browser.newContext({ baseURL: own.url })).newPage();
}

/** Presses every arrow on everything found so far, until nothing new turns up. */
export async function reachedByArrows(page: Page) {
  const focused = page.locator(":focus");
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
}

/** Holds back every answer from this address until the returned function is called. */
export async function hold(page: Page, address: string | RegExp) {
  let free = () => {};
  const held = new Promise<void>((resolve) => (free = resolve));
  await page.route(address, async (route) => {
    await held;
    await route.fallback();
  });
  return free;
}

/** Notes every answer of the server that the page has read and dealt with: see `dealtWith`. */
export const noteAnswers = (page: Page) =>
  page.addInitScript(() => {
    const answers: string[] = [];
    Object.assign(window, { answers });
    const read = Response.prototype.text;
    Response.prototype.text = async function () {
      const text = await read.call(this);
      // Everything that the page does with it at once comes first.
      setTimeout(() => answers.push(new URL(this.url).pathname));
      return text;
    };
  });

/**
 * Lets answers go that a test holds back, and waits until the page has dealt with so many from this address: when
 * nothing has happened by then, nothing will.
 */
export async function dealtWith(page: Page, address: string, free: () => void, count = 1) {
  const answers = () =>
    page.evaluate((address) => {
      const { answers } = window as unknown as { answers: string[] };
      return answers.filter((answer) => answer === address).length;
    }, address);
  const before = await answers();
  free();
  await expect.poll(answers).toBeGreaterThanOrEqual(before + count);
}

/** Signs this browser in without the sign-in page. */
export async function signIn(page: Page, who = ALEX) {
  const reply = await page.request.post("/v1/sign-in", { data: who });
  expect(reply.status()).toBe(200);
}

/** Signs in on the sign-in page that is open. */
export async function typeSignIn(page: Page, { name, password } = ALEX) {
  await field(page, "Name").fill(name);
  await field(page, "Password").fill(password);
  await button(page, "Sign in").click();
}

/** What a screen reader and the browser's own rules would trip over. */
export async function expectAccessible(page: Page) {
  // Late fonts would move the text while it's being judged.
  await page.evaluate(() => document.fonts.ready);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    violations.map(({ id, nodes }) => ({ id, nodes: nodes.map((node) => node.html) })),
  ).toEqual([]);
}
