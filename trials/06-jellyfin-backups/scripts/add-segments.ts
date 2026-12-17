// Writes made-up intro and credits markers into a STOPPED throwaway Jellyfin's database. Jellyfin's
// API can read markers (GET /MediaSegments/{itemId}) but has no route to write them; on a real
// server they come from plugins. This stands in for such a plugin so the backup has markers in it.
// Type numbers follow the order of MediaSegmentType in the public API reference
// (Unknown, Commercial, Preview, Recap, Outro, Intro); the trial checks them through the API after.
// Usage: bun add-segments.ts <jellyfin.db> <item-id> [item-id...]
import { Database } from "bun:sqlite";

const [dbPath, ...items] = process.argv.slice(2);
if (!dbPath || items.length === 0) throw new Error("usage: bun add-segments.ts <jellyfin.db> <item-id>...");
const db = new Database(dbPath);
const dashed = (id: string) => id.replace(/-/g, "").replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5").toUpperCase();
const ins = db.query(
  "insert into MediaSegments (Id, EndTicks, ItemId, SegmentProviderId, StartTicks, Type) values (?, ?, ?, ?, ?, ?)",
);
for (const item of items) {
  ins.run(crypto.randomUUID().toUpperCase(), 10_000_000, dashed(item), "rustfin-trial", 0, 5); // Intro 0-1 s
  ins.run(crypto.randomUUID().toUpperCase(), 20_000_000, dashed(item), "rustfin-trial", 15_000_000, 4); // Outro 1.5-2 s
}
db.close();
console.log(`added ${items.length * 2} markers`);
