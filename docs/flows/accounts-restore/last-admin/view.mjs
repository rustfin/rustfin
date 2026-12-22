// Chart words for LastAdmin.tla.
export const title = "The last working admin";
const works = (v) => Object.values(v.acct).filter((s) => s === "works").length;
export const state = (v) => {
  const n = works(v);
  if (v.stuck) return "Recovery command ran, still nobody can get in";
  if (n === 2) return "Two admins work";
  if (n === 1) return "One admin works";
  return v.cause === "restore" ? "No admin works after a restore" : "No admin works after a click";
};
export const step = (a, from, to) => {
  const f = works(from), t = works(to);
  if (a === "TheClickIsSaved") return t < f ? "an admin is switched off, removed, demoted or sent a new password" : "the click is refused";
  if (a === "AnAdminClicks") return "an admin clicks";
  if (a === "AnotherAdminLetsThemBackIn") return "the other admin lets them back in";
  if (a === "ARestoreSwitchesAdminsOff") return "a backup is restored";
  return t ? "owner runs the recovery command" : "recovery command only sets a password, which does not help";
};
export const group = (v) => (works(v) === 2 ? "two working admins" : works(v) === 1 ? "one working admin" : "none");
export const colors = { "two working admins": "teal", "one working admin": "blue", none: "orange" };
