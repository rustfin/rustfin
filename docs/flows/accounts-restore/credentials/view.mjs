// Chart words for Credentials.tla.
export const title = "A password or PIN changed after the backup, then a restore";
const door = { "right PIN": "their PIN opens it", "old PIN": "the old PIN opens it", anyone: "open to anyone, no PIN", blocked: "PIN blocked until a password sign-in or reset", "password only": "only the password opens it" };
export const state = (v) => {
  if (v.stage === "before") {
    const c = [v.pw && "password", v.pin && "PIN"].filter(Boolean).join(" and ");
    return `${v.who}: ${c ? `${c} changed since the backup` : "nothing changed since the backup"}`;
  }
  if (v.off) return v.who === "Dad" ? `Dad is locked out, ${v.told ? "told to run the recovery command" : "and nothing says how to get back in"}` : `Mum is off, ${v.off}`;
  if (v.opens === "anyone" && !v.pin) return "Mum: open to anyone, as before (never had a PIN)";
  if (v.opens === "anyone" && v.stage === "restored, no record") return "Mum: open to anyone, her PIN was set after the backup and no record says so";
  return `${v.who} is on, ${door[v.opens]}`;
};
export const step = (a, from) => ({ TheyChangeTheirPassword: "changes the password", TheySetOrChangeTheirPin: "sets or changes the PIN",
  ABackupIsRestoredWithTheRecord: "restored, record found", ABackupIsRestoredWithoutTheRecord: "restored, no record",
  TheyGetANewPassword: from.who === "Dad" ? "runs the recovery command" : "sets a new password from the link", TheAdminApprovesThem: "admin approves the review",
  TheySetAFreshPin: "sets a new PIN after a password sign-in", Done: "end" })[a];
export const group = (v) => (v.stage === "before" ? "before" : v.off ? "off" : "on");
export const colors = { before: "tan", off: "orange", on: "teal" };
