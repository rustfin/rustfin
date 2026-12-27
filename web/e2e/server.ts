// What the tests in this folder share: the real program on a folder of its own, and a page that may not complain.
import { AxeBuilder } from "@axe-core/playwright";
import { type Browser, expect, type Locator, type Page, test as base } from "@playwright/test";
import { type Client, createClient } from "@rustfin/toolkit";
import { Database } from "bun:sqlite";
import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { createServer, request as send, type Server as Proxy } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const root = join(import.meta.dirname, "../..");
const program = join(root, "target/debug/rustfin");
const ffmpeg = join(root, "target/ffmpeg/ffmpeg");

/** The first admin. */
export const ALEX = { name: "alex", password: "seven green lamps by the harbour" };
/** A regular user. */
export const ROBIN = { name: "robin", password: "blue kettle sails" };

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

  get backups() {
    return join(this.config, "backups");
  }

  /** Adds a library for films with an empty folder of its own. */
  addLibrary(app: Client, name: string) {
    const folder = join(this.#folder, "media", crypto.randomUUID());
    mkdirSync(folder, { recursive: true });
    return app.addLibrary({ name, kind: "films", folders: [folder] });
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

  #change(query: string) {
    const db = new Database(join(this.#folder, "config/rustfin.db"));
    db.run(query);
    db.close();
  }

  /** As if everyone typed their password more than 15 minutes ago. */
  letTimePass() {
    this.#change("UPDATE sessions SET confirmed_at = 0");
  }

  /** As if every open link was made too long ago. */
  expireLinks() {
    this.#change(`UPDATE links SET ends_at = ${Date.now() - 1000} WHERE state = 'open'`);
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
    async ({ page }, use) => {
      const said: string[] = [];
      page.on("console", (line) => {
        // Browsers also write down every refusal of the server, which is a normal answer.
        const isAnswer = line.location().url.includes("/v1/");
        // And that one header does nothing on http://, except at localhost.
        const isPlain = line.text().includes("Cross-Origin-Opener-Policy header has been ignored");
        // Firefox's number for a font that was still on its way when the page was left.
        const isLeft = line.text().includes("status=2152398850");
        if (line.type() === "error" && !isAnswer && !isPlain && !isLeft) said.push(line.text());
      });
      page.on("pageerror", (error) => said.push(error.message));
      await use();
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

/** Signs this browser in without the sign-in page. */
export async function signIn(page: Page, who = ALEX) {
  const reply = await page.request.post("/v1/sign-in", { data: who });
  expect(reply.status()).toBe(200);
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
