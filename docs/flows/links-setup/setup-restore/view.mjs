// Chart words for SetupRestore.tla.
export const title = "Restoring a backup from the first-run setup page";
export const state = (v) => {
  const wiped = v.b === "you are the admin" && !v.newAdmin;
  if (v.a === "done") {
    if (wiped) return "Backup restored, the new admin made meanwhile is wiped";
    return v.allOff ? (v.told ? "Backup restored, every account off, the page says which command to run" : "Backup restored, every account off, the page doesn't say what to do") : "Backup restored, sign in as before";
  }
  if (v.newAdmin) return v.a === "restoring" ? "A new admin was made while the restore runs" : v.data === "half restored" ? "A new admin on half-restored data" : v.a === "too late" ? "Set up with a new admin, the restore is refused" : "Set up with a new admin";
  if (v.a === "restoring") return v.b === "wait, a restore is running" ? "Restoring, the other browser is told to wait" : "Restoring";
  if (v.a === "stopped" || v.data === "half restored") return v.data === "half restored" ? "Stopped halfway, half the data is there" : "Restore stopped, setup still open, same code";
  return "Setup is open: new admin or restore a backup";
};
export const step = (a) => ({ YouStartTheRestore: "pick a backup and start", TheRestoreIsRefused: "try to restore",
  TheRestoreFinishesWithTheRecord: "it finishes, access record confirmed", TheRestoreFinishesWithoutTheRecord: "it finishes, no access record",
  TheServerCrashesDuringTheRestore: "the server crashes", TheOtherBrowserFinishesSetup: "the other browser makes a new admin",
  TheOtherBrowserIsToldToWait: "the other browser presses Finish", TheOtherBrowserIsRefused: "the other browser is told 'already set up'",
  TheOwnerRunsTheRecoveryCommand: "the owner runs the recovery command", Done: "end" })[a];
export const group = (v) => (v.a === "done" || v.newAdmin ? "done" : v.a === "restoring" ? "busy" : "open");
export const colors = { done: "teal", busy: "orange", open: "blue" };
