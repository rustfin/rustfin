// What the server answers with, before any browser does something with it.
import { expect } from "@playwright/test";
import { test } from "./server.ts";

test("every address outside /v1 is the app, and an unknown one in /v1 is an error", async ({
  request,
}) => {
  const start = await (await request.get("/")).text();
  expect(start).toContain("/_app/immutable/entry/start.");
  expect(start).toMatch(
    /http-equiv="content-security-policy" content="default-src 'none';[^"]* script-src 'self' 'sha256-[^' ]+';/,
  );
  for (const path of [
    "/sign-in",
    "/no/such/page",
    "/index.html",
    "/%2e%2e/%2e%2e/Cargo.toml",
    "/..%2f..%2fpackage.json",
  ]) {
    const page = await request.get(path);
    expect(page.status(), path).toBe(200);
    expect(await page.text(), path).toBe(start);
    const headers = page.headers();
    expect(headers["content-type"], path).toBe("text/html");
    expect(headers["cache-control"], path).toBe("no-cache");
    expect(headers["content-security-policy"], path).toBe(
      "frame-ancestors 'none'; object-src 'none'",
    );
    expect(headers["cross-origin-opener-policy"], path).toBe("same-origin");
    expect(headers["referrer-policy"], path).toBe("same-origin");
    expect(headers["x-content-type-options"], path).toBe("nosniff");
  }
  for (const path of [
    "/v1",
    "/v1/",
    "/v1/no/such/route",
    "/_app/immutable/entry/gone.js",
    "/_app/gone.json",
  ]) {
    const answer = await request.get(path);
    expect(answer.status(), path).toBe(404);
    expect(await answer.json(), path).toEqual({ error: "not_found" });
    expect(answer.headers()["cache-control"], path).toBe("no-store");
  }
  expect((await request.post("/sign-in")).status()).toBe(405);
});

test("a file with a hash in its name is kept for a year, and sent packed to who can unpack it", async ({
  request,
}) => {
  const start = await (await request.get("/")).text();
  const script = start.match(/\/_app\/immutable\/entry\/start\.[^"]+\.js/)![0];
  const packing = async (path: string, accepted: string) => {
    const answer = await request.get(path, { headers: { "accept-encoding": accepted } });
    const headers = answer.headers();
    expect(headers["vary"]).toBe("accept-encoding");
    return {
      type: headers["content-type"],
      cache: headers["cache-control"],
      as: headers["content-encoding"],
      text: await answer.text(),
    };
  };
  const plain = await packing(script, "identity");
  expect(plain).toMatchObject({
    type: "text/javascript",
    cache: "public, max-age=31536000, immutable",
    as: undefined,
  });
  expect(await packing(script, "gzip, br")).toEqual({ ...plain, as: "br" });
  expect(await packing(script, "gzip, br;q=0")).toEqual({ ...plain, as: "gzip" });
  // Also when the start page stands in for another address.
  expect(await packing("/sign-in", "gzip")).toMatchObject({
    type: "text/html",
    cache: "no-cache",
    as: "gzip",
    text: start,
  });
});
