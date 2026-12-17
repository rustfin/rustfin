// Static file server for the trial pages, clips and libraries (bun server.ts [port] [--gzip]).
import { resolve, normalize } from "node:path";

const root = import.meta.dir;
const port = Number(process.argv[2] ?? 8707);
// --gzip compresses scripts and WASM like a real web server would. The throttled runs use it so
// download times on Slow 4G are what a phone would see; the first desktop runs went without.
const gzip = process.argv.includes("--gzip");
const gzipped = new Map<string, Uint8Array<ArrayBuffer>>();

// The browser players need these for SharedArrayBuffer (libmedia's threads); the bytes-served
// counter lets the test runner read real download sizes per page load.
const headers = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
  "Cache-Control": "no-store",
};

const server = Bun.serve({
  port,
  hostname: "127.0.0.1",
  async fetch(req) {
    const url = new URL(req.url);
    let path = decodeURIComponent(url.pathname);
    if (path === "/") path = "/index.html";
    const full = normalize(resolve(root, "." + path));
    if (!full.startsWith(root + "/")) return new Response("no", { status: 403 });
    const file = Bun.file(full);
    if (!(await file.exists())) return new Response("not found", { status: 404, headers });
    // Range support: MKV demuxers and <video> read the file in pieces.
    const range = req.headers.get("range")?.match(/bytes=(\d*)-(\d*)/);
    if (range) {
      const size = file.size;
      const start = range[1] ? Number(range[1]) : size - Number(range[2]);
      const end = range[1] && range[2] ? Math.min(Number(range[2]), size - 1) : size - 1;
      return new Response(file.slice(start, end + 1), {
        status: 206,
        headers: {
          ...headers,
          "Content-Type": file.type,
          "Content-Range": `bytes ${start}-${end}/${size}`,
          "Accept-Ranges": "bytes",
        },
      });
    }
    if (gzip && /\.(js|wasm|html)$/.test(full) && req.headers.get("accept-encoding")?.includes("gzip")) {
      if (!gzipped.has(full)) gzipped.set(full, Bun.gzipSync(await file.bytes()));
      return new Response(gzipped.get(full), { headers: { ...headers, "Content-Type": file.type, "Content-Encoding": "gzip" } });
    }
    return new Response(file, { headers: { ...headers, "Accept-Ranges": "bytes", "Content-Type": file.type } });
  },
});
console.log(`trial 07 pages on http://${server.hostname}:${server.port}/`);
