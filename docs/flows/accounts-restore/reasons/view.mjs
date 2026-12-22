// Chart words for Reasons.tla.
const why = { admin: "switched off by the admin", password: "needs a new password", review: "waiting on restore review" };
export const title = "One account and its switch-off reasons";
export const state = (v) => {
  const r = [...v.reasons];
  const n = r.length;
  if (n && v.session !== "none") return "Off, but someone is still signed in";
  if (n > 1) return "Off, two or three reasons left";
  if (n === 1) return `Off: ${why[r[0]]}`;
  if (v.session === "outdated") return "On, an old sign-in got through";
  if (v.session === "ok") return "On, signed in";
  return v.trying === "no" ? "On, nobody signed in" : "On, signing in";
};
const words = {
  TheAdminSwitchesItOff: "admin switches it off", TheAdminSwitchesItOn: "admin switches it on",
  ANewPasswordIsRequired: "a new password is required", ThePersonSetsANewPassword: "person sets a new password from the link",
  ARestoreNeedsReview: "a restore needs review", TheAdminApprovesTheReview: "admin approves it",
  ThePasswordIsRight: "types the right password", SomeoneOpensItFromThePicker: "picked on Who's watching?",
  ThePersonSignsOut: "signs out", TheLinkDies: "the reset link expires", TheAdminSendsAnotherLink: "admin sends another link",
};
export const step = (a, from, to) => {
  const f = [...from.reasons].length, t = [...to.reasons].length;
  if (a === "TheSignInIsSaved") return to.session === "none" ? "sign-in refused, start again" : "sign-in finishes";
  if (f && t > f) return "another reason is added";
  if (f > 1 && t < f) return "one reason is cleared";
  return words[a];
};
export const group = (v) => ([...v.reasons].length ? "switched off" : v.session === "ok" ? "signed in" : "on, nobody in");
export const colors = { "switched off": "orange", "signed in": "teal", "on, nobody in": "blue" };
