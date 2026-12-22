// Chart words for Housepass.tla.
export const title = "The household password is changed after a babysitter knew it";
const pw = { old: "old password works", new: "new password works", none: "needs a new password" };
export const state = (v) => (v.restored ? "Restored, " : v.changed ? "Changed, " : "Before, ") + pw[v.pw] + (v.changed && v.restored && v.pw === "old" ? " again" : "")
  + (v.sitter === "in" ? ", babysitter signed in" : "");
const words = {
  TheSitterSignsInWithTheOldPassword: "babysitter types the old password", TheSitterSignsOut: "babysitter signs out",
  TheAdminChangesTheHouseholdPassword: "admin changes the household password", AnOlderBackupIsRestored: "an older backup is restored",
  TheAdminSetsANewOne: "admin sets a new one", Settled: "nothing more to do",
};
export const step = (a) => words[a];
export const group = (v) => pw[v.pw];
export const colors = { "old password works": "tan", "new password works": "teal", "needs a new password": "yellow" };
