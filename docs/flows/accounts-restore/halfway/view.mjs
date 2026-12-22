// Chart words for Halfway.tla.
export const title = "One restore, step by step";
export const state = (v) => {
  const sam = v.removed ? ", Sam removed" : "";
  if (v.data === "applied" && v.removed && !v.seen) return "Restored, but Sam is back: he was removed while it ran";
  if (v.data === "raw" || (v.data === "applied" && v.files === "today")) return v.open ? "Half restored and answering people" : "Half restored, closed";
  if (v.data === "applied") return v.open ? "Restored, record applied, everyone signed out" : "Restored, closed";
  if (!v.open) return v.step === "ready" ? "Backup ready, doors closed" : v.step === "applied" ? "Newest record applied to the unpacked copy, doors closed" : "Server stopped, nothing changed";
  if (v.step === "unpacked") return `Checking the backup beside today's data${sam}`;
  if (v.step === "failed") return "Restore failed, nothing changed";
  return `Running on today's data${sam}`;
};
export const step = (a) => ({ TheSecondAdminRemovesSam: "another admin removes Sam", TheBackupIsUnpacked: "an admin starts a restore", TheBackupTurnsOutBroken: "the backup is broken or too new",
  PlanPutsTheDatabaseIn: "the database is put back", PlanPutsTheFilesIn: "the files are put back", PlanAppliesTheRecord: "the record is re-applied",
  TheRestoreIsMarkedReady: "the backup is fine, doors close", TheRecordIsAppliedToTheCopy: "the newest record is applied to the copy", TheDatabaseIsSwapped: "the database is swapped",
  TheFilesAreSwapped: "the files are swapped", TheServerOpens: "the server opens", ThePowerGoes: "the power goes", TheServerStartsAgain: "server starts again" })[a];
export const group = (v) => (!v.open ? "nobody can connect" : v.data === "today" ? "today's data" : "restored data");
export const colors = { "nobody can connect": "tan", "today's data": "blue", "restored data": "teal" };
