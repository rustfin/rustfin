// Chart words for Narrowed.tla.
export const title = "What a person may do, before and after a restore";
const may = (s) => ([...s].length ? [...s].sort().map((r) => (r === "movies" ? "sees Movies" : "runs the server")).join(" and ") : "neither");
const has = (s, r) => [...s].includes(r);
export const state = (v) => {
  if (has(v.after, "not restored")) return `Now: ${may(v.now)}`;
  const more = [...v.after].filter((r) => !has(v.now, r));
  if (more.length) return `Restored: may do more than before the restore`;
  const lost = [...v.now].filter((r) => has(v.backup, r) && !has(v.after, r));
  if (lost.length) return `Restored: lost something that had been given back`;
  return `Restored: ${may(v.after)}`;
};
export const step = (a) => ({ TheAdminTakesARightAway: "admin takes one away", TheAdminGivesARightBack: "admin gives one back", ABackupIsTaken: "a backup is taken",
  TheBackupIsRestored: "the backup is restored", Done: "end" })[a];
export const group = (v) => (has(v.after, "not restored") ? "now" : "restored");
export const colors = { now: "teal", restored: "purple" };
