// Chart words for SwitchOff.tla.
export const title = "A reset link and the reasons an account is off";
export const state = (v) => {
  const why = [v.adminOff && "switched off by an admin", v.needsPw && "needs a new password"].filter(Boolean).join(" and ");
  if (v.page) return v.page === "saved, sign in" ? (why ? `Page says 'saved, sign in', but the account is ${why}` : "Page says 'saved, sign in', and it works") : "Page says 'saved, but an admin switched this account off'";
  return `${why ? `Off: ${why}` : "Works"}${v.link === "open" ? ", link out" : ""}`;
};
// Hidden: an admin switching the account on or off while a link is out (4 arrows; the same switches show without a link).
export const step = (a, from) => (from.link === "open" && a.startsWith("TheAdminSwitches")) ? null : ({ TheAdminSendsAResetLink: "an admin sends a reset link", TheyUseTheLink: "they set a password from the link", TheLinkRunsOutOrIsCancelled: "the link runs out or is cancelled",
  TheAdminSwitchesThemOff: "an admin switches them off", TheAdminSwitchesThemOn: "an admin switches them on" })[a];
export const group = (v) => (v.adminOff || v.needsPw ? "off" : "on");
export const colors = { off: "orange", on: "teal" };
