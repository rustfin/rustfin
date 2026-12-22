// Chart words for RecordWrite.tla.
export const title = "Switching Sam off: database, access record, and the copy beside the backups";
export const state = (v) => {
  if (v.sam[1] !== "not restored") {
    const [s, where] = [v.sam[1], v.sam[2]];
    const bad = v.saw === "unsure" ? " (he was being changed when the power went)" : s !== v.saw ? (s === "on" ? ", but he was switched off" : ", but he was on") : "";
    return `Restored ${where === "here" ? "on this machine" : "on a new machine"}: Sam ${s}${bad}`;
  }
  const mid = v.doing[1] !== "none";
  const behind = v.copy !== v.db && !mid;
  if (mid) return "Saving a change";
  if (v.db === "damaged") return "Server stopped, database damaged";
  if (!v.power) return v.rec !== v.db ? "Stopped halfway: record and database disagree" : "Server stopped";
  if (v.rec !== v.db) return "Running, record and database disagree";
  return `Sam is ${v.db}${behind ? ", copy is behind" : ""}`;
};
const words = {
  TheAdminClicks: "admin switches Sam off or on", ThePowerGoes: "the power goes", TheDatabaseTurnsOutDamaged: "the database turns out damaged", TheServerStartsAgain: "server starts again",
  TheBackupsFolderGoesAway: "backups folder goes offline", TheBackupsFolderComesBack: "backups folder comes back, copy catches up",
  ABackupIsRestoredHere: "a backup is restored here", ABackupIsRestoredOnANewMachine: "machine lost, a backup is restored on a new one",
  TheAdminSeesItIsDone: "saved, admin sees Done", TheFirstPlaceIsWritten: "first place written", TheSecondPlaceIsWritten: "second place written", Done: "end",
};
export const step = (a) => words[a];
export const group = (v) => (v.sam[1] !== "not restored" ? "restored" : v.power ? "on" : "stopped");
export const colors = { restored: "purple", on: "teal", stopped: "tan" };
