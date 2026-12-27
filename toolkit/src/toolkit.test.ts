// The toolkit against the real server, and against a stand-in for what the real one won't do on demand.
import { afterEach, expect, test } from "bun:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { background, createClient, type LiveEvent, subscribe } from "./index";

const program = join(import.meta.dir, "../../target/debug/rustfin");

const cleanUps: (() => unknown)[] = [];
afterEach(async () => {
  for (const cleanUp of cleanUps.splice(0).reverse()) await cleanUp();
});

const settings = (folder: string, port: number) => ({
  RUSTFIN_HTTP__ADDRESS: "127.0.0.1",
  RUSTFIN_HTTP__PORT: String(port),
  RUSTFIN_FOLDERS__CONFIG: join(folder, "config"),
  RUSTFIN_FOLDERS__CACHE: join(folder, "cache"),
  RUSTFIN_FOLDERS__TRANSCODE: join(folder, "transcode"),
  RUSTFIN_UPDATES__CHECK: "false",
});

/** Starts the server and waits until it listens. */
async function startServer(folder: string, port: number) {
  const server = Bun.spawn([program], { env: settings(folder, port), stderr: "pipe" });
  const stop = async () => {
    server.kill();
    await server.exited;
  };
  cleanUps.push(stop);
  // Read to the end, not only to the line below: a full pipe would hold the server up.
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

/** Starts a server on a folder of its own, with alex as its admin. */
async function startWithAlex() {
  if (!existsSync(program)) throw new Error("build the server first: cargo build");
  const folder = mkdtempSync(join(tmpdir(), "rustfin-toolkit-"));
  cleanUps.push(() => rmSync(folder, { recursive: true }));
  const free = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => new Response() });
  const port = free.port!;
  await free.stop(true);

  const stopServer = await startServer(folder, port);
  const password = "seven green lamps by the harbour";
  const made = Bun.spawnSync([program, "recover-admin", "alex"], {
    env: settings(folder, port),
    stdin: Buffer.from(password),
  });
  expect(made.exitCode).toBe(0);
  return { baseUrl: `http://127.0.0.1:${port}`, folder, port, password, stopServer };
}

test("signs in, and live updates come back after the server was away but not after a sign-out", async () => {
  const { baseUrl, folder, port, password, stopServer } = await startWithAlex();
  const nobody = createClient({ baseUrl });
  expect((await nobody.getMe()).status).toBe(401);
  const signIn = await nobody.createToken({ name: "alex", password });
  if (signIn.status !== 200) throw new Error(`refused: ${signIn.data.error}`);
  const client = createClient({ baseUrl, token: signIn.data.token });
  const reply = await client.getServer();
  if (reply.status !== 200) throw new Error(`refused: ${reply.data.error}`);
  expect(reply.data.name).toBe("Rustfin");

  const events: LiveEvent[] = [];
  const hellos = counter();
  const reloads = counter();
  const losses = counter();
  const signedOut = counter();
  cleanUps.push(
    subscribe(client, {
      onEvent(event) {
        events.push(event);
        hellos.count();
      },
      onReload: reloads.count,
      onLost: losses.count,
      onSignedOut: signedOut.count,
    }),
  );
  await hellos.reaches(1);
  expect(events).toEqual([{ type: "hello", version: reply.data.version }]);
  expect(reloads.times).toHaveLength(0);
  expect(losses.times).toHaveLength(0);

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
  await losses.reaches(1);
  expect(tries.times[1]! - tries.times[0]!).toBeGreaterThan(1_900);
  await proxy.stop(true);

  await startServer(folder, port);
  await hellos.reaches(2);
  await reloads.reaches(1);
  expect(reloads.times).toHaveLength(1);

  expect(signedOut.times).toHaveLength(0);
  expect((await client.signOut()).status).toBe(204);
  await signedOut.reaches(1);
}, 30_000);

test("a household's device acts for whoever its screen shows, and hears when that is over", async () => {
  const { baseUrl, password } = await startWithAlex();
  const signIn = async (name: string, password: string) => {
    const reply = await createClient({ baseUrl }).createToken({ name, password });
    if (reply.status !== 200) throw new Error(`refused: ${reply.data.error}`);
    return reply.data.token;
  };
  const alex = createClient({ baseUrl, token: await signIn("alex", password) });
  const home = { name: "home", password: "yellow kettle drum" };
  const household = await alex.addHousehold(home);
  if (household.status !== 201) throw new Error(`refused: ${household.data.error}`);
  const added = await alex.addAccount({
    name: "robin",
    role: "regular",
    rating_cap: 6,
    household_id: household.data.id,
  });
  if (added.status !== 201) throw new Error(`refused: ${added.data.error}`);
  const robin = added.data.id;

  const changes = counter();
  const token = await signIn(home.name, home.password);
  const tv = createClient({ baseUrl, token, onProfileChanged: changes.count });
  expect((await tv.getMe()).data).toMatchObject({ account: null, household: { name: "home" } });
  expect((await tv.listProfiles()).data).toEqual([{ id: robin, name: "robin", asks: "nothing" }]);
  const refused = await tv.listLibraries();
  expect(refused).toMatchObject({ status: 403, data: { error: "profile_needed" } });
  expect(changes.times).toHaveLength(0);

  // The new token and the new number, without any help of the app.
  const opened = await tv.openProfile(robin, {});
  expect(opened).toMatchObject({ status: 200, data: { account: { name: "robin" } } });
  expect((await tv.listLibraries()).status).toBe(200);
  expect((await tv.listLibraries(background)).status).toBe(200);

  const hellos = counter();
  const losses = counter();
  cleanUps.push(
    subscribe(tv, {
      onEvent: hellos.count,
      onReload() {},
      onLost: losses.count,
      onSignedOut: () => losses.count(),
    }),
  );
  await hellos.reaches(1);
  // More rights than when it was opened: back to the picker. The updates find out by themselves.
  await alex.changeAccount(robin, { rating_cap: 12 });
  await changes.reaches(1);
  expect((await tv.listLibraries()).data).toMatchObject({ error: "profile_changed" });
  await changes.reaches(2);
  expect((await tv.getMe()).data).toMatchObject({ account: null });
  expect((await tv.openProfile(robin, {})).status).toBe(200);
  await hellos.reaches(2);
  expect(losses.times).toHaveLength(0);
}, 30_000);

test("the client goes on with every answer that says who is there", async () => {
  const description = await Bun.file(join(import.meta.dir, "../../api/openapi.json")).json();
  const says = (schema: any): boolean =>
    schema?.$ref
      ? says(description.components.schemas[schema.$ref.split("/").pop()])
      : !!schema?.properties?.switch_number || !!schema?.allOf?.some(says);
  const operations: any[] = Object.values(description.paths).flatMap((path: any) => Object.values(path));
  const names: string[] = operations
    .filter((operation) => says(operation.responses["200"]?.content?.["application/json"]?.schema))
    .map((operation) => operation.operationId);
  expect(names).toContain("openProfile");

  let number = 1;
  let refuse = () => {};
  const presses = counter();
  const sent: (string | null)[] = [];
  let isSlow = false;
  let answer = () => {};
  const questions = counter();
  const standIn = Bun.serve({
    port: 0,
    fetch(request) {
      sent.push(request.headers.get("rustfin-switch-number"));
      if (isSlow && request.url.endsWith("/v1/me")) {
        const who = Response.json({ switch_number: number });
        return new Promise<Response>((resolve) => {
          answer = () => resolve(who);
          questions.count();
        });
      }
      if (request.url.endsWith("/v1/libraries")) {
        const refusal = Response.json({ error: "profile_changed" }, { status: 403 });
        return new Promise<Response>((resolve) => {
          refuse = () => resolve(refusal);
          presses.count();
        });
      }
      return Response.json({ switch_number: number });
    },
  });
  cleanUps.push(() => standIn.stop(true));
  const changes = counter();
  const client = createClient({ baseUrl: standIn.url.origin, onProfileChanged: changes.count });
  const withToken = createClient({ baseUrl: standIn.url.origin, token: "rf_s_made_up" });
  for (const who of [withToken, client]) {
    await who.getMe();
    for (const name of names) {
      await who.getServer();
      const before = sent.at(-1)!;
      number += 1;
      await (who as any)[name]({}, {});
      await who.getServer();
      const isForOthers = ["createToken", ...(who === withToken ? ["signIn", "setUp", "join"] : [])];
      const expected = isForOthers.includes(name) ? before : String(number);
      expect([name, sent.at(-1)!]).toEqual([name, expected]);
    }
  }

  // Asked before someone else came, and answered after it.
  isSlow = true;
  const question = client.getMe();
  await questions.reaches(1);
  number += 1;
  await client.signIn({ name: "robin", password: "" });
  answer();
  await question;
  await client.getServer();
  expect(sent.at(-1)).toBe(String(number));
  isSlow = false;

  // Sent before the app knew who is there now, and refused after it.
  for (const isLate of [true, false]) {
    const press = client.listLibraries();
    await presses.reaches(isLate ? 1 : 2);
    if (isLate) {
      number += 1;
      await client.getMe();
    }
    refuse();
    expect((await press).status).toBe(403);
    await Bun.sleep(0);
    expect(changes.times).toHaveLength(isLate ? 0 : 1);
  }
});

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
  let isSignedIn = true;
  const standIn = Bun.serve({
    port: 0,
    fetch(request) {
      sent.push(`${request.headers.get("authorization")} ${new URL(request.url).pathname}`);
      if (!request.url.endsWith("/v1/live")) {
        return Response.json({ error: "service_unavailable" }, { status: 503 });
      }
      if (!isSignedIn) return Response.json({ error: "unauthorized" }, { status: 401 });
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
  const signedOut = counter();
  const handlers = {
    onEvent: hellos.count,
    onReload: reloads.count,
    onSignedOut: signedOut.count,
  };
  const stop = subscribe(client, handlers);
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
  cleanUps.push(subscribe(client, handlers));
  show(true);
  await reloads.reaches(3);

  // Told that nobody is signed in: it says so once and asks no more, also when the page comes back.
  show(false);
  isSignedIn = false;
  sent.length = 0;
  expect(signedOut.times).toHaveLength(0);
  show(true);
  await signedOut.reaches(1);
  await Bun.sleep(1_500);
  show(false);
  show(true);
  await Bun.sleep(100);
  expect(sent).toHaveLength(1);
  expect(signedOut.times).toHaveLength(1);
});

test("the example in the README is the one the type check reads", async () => {
  const [, example] = (await Bun.file(join(import.meta.dir, "../example.ts")).text()).split(/^\/\/.*\n/);
  expect(await Bun.file(join(import.meta.dir, "../README.md")).text()).toContain(`\`\`\`ts\n${example}\`\`\``);
});
