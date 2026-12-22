// Chart words for WhichRecord.tla.
export const title = "Which access record a restore trusts";
export const state = (v) => {
  const m = v.at === "Old" ? "old machine" : "new machine";
  if (v.known) return "Sam and the key are back: the admin saw how old the record was and went ahead";
  if (v.silent) return `On the ${m}: Sam is back and nobody was asked`;
  const s = { on: "Sam on", off: "Sam switched off, key revoked", review: "everyone off, waiting for review" }[v.sam];
  return `On the ${m}: ${s}${v.copy === "overwritten" ? ", copy overwritten" : ""}`;
};
export const step = (a, from, to) => {
  if (a === "ABackupIsRestored") return { auto: "restored, own record used without a question", asked: "restored, admin confirms the date", review: "restored, no record or not confirmed" }[to.last];
  return { TheAdminSwitchesSamOffAndRevokesTheKey: "admin switches Sam off, revokes the key", AnotherServerUsesTheSameFolder: "another server uses the same backups folder",
    TheBackupsAreMovedWithoutTheCopy: "backups moved without the copy", TheOtherMachineRunsItsNightlyBackup: "the replaced machine is switched on and makes its nightly backup", TheAdminReviewsSam: "admin reviews the list", Done: "end" }[a];
};
export const group = (v) => v.sam;
export const colors = { on: "teal", off: "blue", review: "orange" };
