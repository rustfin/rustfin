// After the run: saves the server's FFmpeg start and seek timings next to the browser numbers.
import { appendFileSync } from "node:fs";

export default async function teardown() {
  const r = await fetch("http://127.0.0.1:8741/api/debug");
  const { events } = await r.json();
  appendFileSync("test-results/numbers.jsonl", `${JSON.stringify({ kind: "server-events", events })}\n`);
}
