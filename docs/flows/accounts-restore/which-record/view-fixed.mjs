// The fixed chart leaves out which machine it is on: with the fix it no longer decides anything.
import * as v from "./view.mjs";
export { group, colors, title } from "./view.mjs";
export const state = (x) => {
  const s = v.state(x).replace(/^On the (old|new) machine: /, "");
  return s[0].toUpperCase() + s.slice(1);
};
export const step = (a, from, to) => {
  if (a !== "ABackupIsRestored") return v.step(a, from, to);
  if (to.last === "review") return "restored, no record found or date not confirmed";
  return to.known ? "restored, only an old record left, its date shown first" : "restored, newest record used";
};
