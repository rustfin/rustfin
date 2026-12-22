// Chart words for RestoreTwice.tla.
export const title = "One person through two backups and any number of restores";
export const state = (v) => {
  if (v.truth === "never made") return "Not added yet";
  if (v.truth === "removed") return { absent: "Removed", off: "Removed, listed as switched off after a restore", on: "Removed, but back on" }[v.live];
  return { on: "On", off: v.wasOn ? "Never removed, but switched off by the restore" : "Off again, because the backup had them off", absent: v.rec === "unknown" ? "Not in the restored backup, record forgot them" : "Not in the restored backup, record remembers them" }[v.live];
};
const which = (b) => ({ absent: "restore a backup without them", on: "restore a backup that has them on", off: "restore a backup that has them off" })[b];
export const step = (a, from) => ({
  TheAdminAddsThePerson: "admin adds them", TheAdminRemovesThePerson: "admin removes them", TheAdminLetsThePersonBackIn: "admin lets them back in",
  TheFirstBackupIsTaken: "a backup is taken", TheSecondBackupIsTaken: "a backup is taken",
  TheFirstBackupIsRestored: which(from.one), TheSecondBackupIsRestored: which(from.two),
})[a];
export const group = (v) => v.live;
export const colors = { on: "teal", off: "orange", absent: "tan" };
