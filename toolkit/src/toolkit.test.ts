// The toolkit against the real server, and against a stand-in for what the real one won't do on demand.
import { afterEach, expect, test } from "bun:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createClient, type LiveEvent, subscribe } from "./index";

const program = join(import.meta.dir, "../../target/debug/rustfin");

const cleanUps: (() => unknown)[] = [];
afterEach(async () => {
  for (const cleanUp of cleanUps.splice(0).reverse()) await cleanUp();
});

/** Starts the server and waits until it listens. */
async function startServer(folder: string, port: number) {
  const server = Bun.spawn([program], {
    env: {
      RUSTFIN_HTTP__ADDRESS: "127.0.0.1",
      RUSTFIN_HTTP__PORT: String(port),
      RUSTFIN_FOLDERS__CONFIG: join(folder, "config"),
      RUSTFIN_FOLDERS__CACHE: join(folder, "cache"),
      RUSTFIN_FOLDERS__TRANSCODE: join(folder, "transcode"),
    },
    stderr: "pipe",
  });
  const stop = async () => {
    server.kill();
    await server.exited;
  };
  cleanUps.push(stop);
  // Read to the end, not only to the line below: the server ends when nobody takes its log.
  let log = "";
  await new Promise<void>((resolve, reject) => {
    void (async () => {
      const decoder = new TextDecoder();
      for await (const chunk of server.stderr) {
        log += decoder.decode(chunk, { stream: true });
        if (log.includes("is listening on")) resolve();
      }
      reject(new Error(`the server did not start: ${log}`));
    })();
  });
  return stop;
}

/** Counts calls, and waits for the next ones. */
function counter() {
  const times: number[] = [];
  let wake = () => {};
  return {
    times,
    count() {
      times.push(performance.now());
      wake();
    },
    async reaches(total: number) {
      while (times.length < total) await new Promise<void>((resolve) => (wake = resolve));
    },
  };
}

test("reads the version, and live updates come back after the server was away", async () => {
  if (!existsSync(program)) throw new Error("build the server first: cargo build");
  const folder = mkdtempSync(join(tmpdir(), "rustfin-toolkit-"));
  cleanUps.push(() => rmSync(folder, { recursive: true }));
  const free = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => new Response() });
  const port = free.port!;
  await free.stop(true);

  const stopServer = await startServer(folder, port);
  const client = createClient({ baseUrl: `http://127.0.0.1:${port}` });
  const reply = await client.getServer();
  if (reply.status !== 200) throw new Error(`refused: ${reply.data.error}`);
  expect(reply.data.name).toBe("Rustfin");

  const events: LiveEvent[] = [];
  const hellos = counter();
  const reloads = counter();
  cleanUps.push(
    subscribe(client, {
      onEvent(event) {
        events.push(event);
        hellos.count();
      },
      onReload: reloads.count,
    }),
  );
  await hellos.reaches(1);
  expect(events).toEqual([{ type: "hello", version: reply.data.version }]);
  expect(reloads.times).toHaveLength(0);

  await stopServer();
  // What a proxy may say while the server behind it is away: a page of its own, with status 200.
  const tries = counter();
  const proxy = Bun.serve({
    port,
    hostname: "127.0.0.1",
    fetch() {
      tries.count();
      return new Response("Back soon", { headers: { "content-type": "text/html" } });
    },
  });
  cleanUps.push(() => proxy.stop(true));
  await tries.reaches(2);
  expect(tries.times[1]! - tries.times[0]!).toBeGreaterThan(1_900);
  await proxy.stop(true);

  await startServer(folder, port);
  await hellos.reaches(2);
  await reloads.reaches(1);
  expect(reloads.times).toHaveLength(1);
}, 30_000);

test("a refusal is a value, and live updates rest while the page is hidden", async () => {
  const page = Object.assign(new EventTarget(), { hidden: false });
  const show = (visible: boolean) => {
    page.hidden = !visible;
    page.dispatchEvent(new Event("visibilitychange"));
  };
  Object.assign(globalThis, { document: page });
  cleanUps.push(() => Reflect.deleteProperty(globalThis, "document"));

  const opened = counter();
  const closed = counter();
  let send = (_event: LiveEvent) => {};
  const sent: string[] = [];
  const standIn = Bun.serve({
    port: 0,
    fetch(request) {
      sent.push(`${request.headers.get("authorization")} ${new URL(request.url).pathname}`);
      if (!request.url.endsWith("/v1/live")) {
        return Response.json({ error: "service_unavailable" }, { status: 503 });
      }
      const body = new ReadableStream({
        start(stream) {
          send = (event) => stream.enqueue(`data: ${JSON.stringify(event)}\n\n`);
          send({ type: "hello", version: "1" });
          opened.count();
        },
        cancel: closed.count,
      });
      return new Response(body, { headers: { "content-type": "text/event-stream" } });
    },
  });
  cleanUps.push(() => standIn.stop(true));
  const client = createClient({ baseUrl: standIn.url.origin, token: "key" });

  const refused = await client.getServer();
  if (refused.status !== 503) throw new Error(`expected a refusal, got ${refused.status}`);
  expect(refused.data.error).toBe("service_unavailable");
  expect(sent).toEqual(["Bearer key /v1/server"]);

  const hellos = counter();
  const reloads = counter();
  const stop = subscribe(client, { onEvent: hellos.count, onReload: reloads.count });
  cleanUps.push(stop);
  await hellos.reaches(1);
  send({ type: "reload" });
  await reloads.reaches(1);

  show(false);
  await closed.reaches(1);
  // Longer than the first wait: a hidden page must not connect again.
  await Bun.sleep(1_500);
  expect(opened.times).toHaveLength(1);
  show(true);
  await hellos.reaches(2);
  await reloads.reaches(2);

  stop();
  await closed.reaches(2);
  show(false);
  show(true);
  await Bun.sleep(1_500);
  expect(opened.times).toHaveLength(2);
  expect([hellos.times.length, reloads.times.length]).toEqual([2, 2]);

  // Started on a hidden page: what the app loaded may be old by the time it is looked at.
  show(false);
  cleanUps.push(subscribe(client, { onEvent: hellos.count, onReload: reloads.count }));
  show(true);
  await reloads.reaches(3);
});

test("the example in the README is the one the type check reads", async () => {
  const [, example] = (await Bun.file(join(import.meta.dir, "../example.ts")).text()).split(/^\/\/.*\n/);
  expect(await Bun.file(join(import.meta.dir, "../README.md")).text()).toContain(`\`\`\`ts\n${example}\`\`\``);
});
