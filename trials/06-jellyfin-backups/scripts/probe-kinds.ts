// Works out, from the outside, which number Jellyfin stores for each user-policy setting. Jellyfin
// keeps policy flags and lists as rows of (Kind number, Value) in its database, and the numbers are
// not in the public API reference. This script flips one setting at a time through the HTTP API on a
// throwaway user and records which database row changed. Clean-room: it only uses the API and reads
// the data file.
// Usage: bun probe-kinds.ts <base-url> <path-to-jellyfin.db>
import { Database } from "bun:sqlite";
import { connect, dashed } from "./lib.ts";

const [base, dbPath] = [process.argv[2], process.argv[3]];
if (!base || !dbPath) throw new Error("usage: bun probe-kinds.ts <base-url> <jellyfin.db>");
const { api, signIn } = connect(base, "probe");
const { version } = await signIn();

const users: { Name: string; Id: string }[] = await api("GET", "/Users");
const probe = users.find((u) => u.Name === "trial-probe") ?? (await api("POST", "/Users/New", { Name: "trial-probe", Password: "probe-pass" }));
const db = new Database(dbPath, { readonly: true });
const uid = dashed(probe.Id);
const snap = (table: "Permissions" | "Preferences") =>
  new Map(
    (db.query(`select Kind, Value from ${table} where upper(UserId) = ?`).all(uid) as { Kind: number; Value: unknown }[]).map(
      (r) => [r.Kind, r.Value],
    ),
  );
const diff = (a: Map<number, unknown>, b: Map<number, unknown>) =>
  [...new Set([...a.keys(), ...b.keys()])].filter((k) => a.get(k) !== b.get(k));

const folders: { ItemId: string }[] = await api("GET", "/Library/VirtualFolders");
const listValue: Record<string, unknown[]> = {
  BlockedTags: ["probe-tag"],
  AllowedTags: ["probe-tag"],
  BlockUnratedItems: ["Book"],
  EnabledDevices: ["probe-device"],
  EnabledChannels: ["00000000000000000000000000000001"],
  BlockedChannels: ["00000000000000000000000000000002"],
  EnabledFolders: [folders[0].ItemId],
  BlockedMediaFolders: [folders[0].ItemId],
  EnableContentDeletionFromFolders: [folders[0].ItemId],
};
const result: Record<string, { table: string; kinds: number[] } | string> = {};
for (const key of Object.keys((await api("GET", `/Users/${probe.Id}`)).Policy)) {
  const policy = (await api("GET", `/Users/${probe.Id}`)).Policy;
  const before = { p: snap("Permissions"), f: snap("Preferences") };
  const orig = policy[key];
  if (typeof orig === "boolean") policy[key] = !orig;
  else if (key in listValue) policy[key] = listValue[key];
  else {
    // Printed rather than dropped, so a setting stored some other way (a Users column) shows up.
    result[key] = `skipped: ${JSON.stringify(orig)} is not a flag or a list this probe knows`;
    continue;
  }
  // Turning admin off/on or disabling must not hit the only admin; this is a throwaway user.
  await api("POST", `/Users/${probe.Id}/Policy`, policy);
  const after = { p: snap("Permissions"), f: snap("Preferences") };
  const p = diff(before.p, after.p);
  const f = diff(before.f, after.f);
  result[key] = p.length ? { table: "Permissions", kinds: p } : f.length ? { table: "Preferences", kinds: f } : "not stored as a Kind row";
  policy[key] = orig;
  await api("POST", `/Users/${probe.Id}/Policy`, policy);
}
await api("DELETE", `/Users/${probe.Id}`);
console.log(JSON.stringify({ version, result }, null, 1));
