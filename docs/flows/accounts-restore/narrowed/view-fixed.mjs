// The fixed chart: what matters after the restore is whether they may do the same as just before, or less.
import * as v from "./view.mjs";
export { group, colors, title } from "./view.mjs";
const size = (s) => [...s].length;
const restored = (x) => !v.state(x).startsWith("Now");
export const state = (x) => (!restored(x) ? v.state(x) : size(x.after) === size(x.now) ? "Restored: the same as just before" : "Restored: less than just before, because the backup had less");
export const step = (a, from, to) => (a === "TheBackupIsRestored" ? (size(to.after) === size(to.now) ? "restored, the backup had all of it" : "restored, the backup had less") : v.step(a, from, to));
