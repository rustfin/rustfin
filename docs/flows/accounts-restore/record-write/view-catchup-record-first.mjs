// The fixed chart: Sam on and Sam off act the same, so the chart shows only whether record and copy are up to date.
import { step as words } from "./view.mjs";
export const title = "Saving an access change (switching Sam off, or on again)";
export const state = (v) => {
  if (v.sam[1] !== "not restored") {
    if (v.sam[2] === "here") return "Restored here: every change the admin saw Done still holds";
    return v.saw !== "unsure" && v.sam[1] !== v.saw ? "Restored on a new machine from a copy the dashboard had said was behind" : "Restored on a new machine: every change the admin saw Done still holds";
  }
  if (v.doing[1] !== "none") return "Saving: record, then database, then copy";
  if (!v.power) return "Server stopped";
  return v.copy !== v.db ? "Saved here, dashboard says the copy is behind" : "Saved everywhere";
};
export const step = (a, from, to) => {
  if (a === "TheAdminClicks") return "admin makes a change";
  if (a === "TheServerStartsAgain") return "server starts, record and copy rewritten from the database";
  if (a === "TheAdminSeesItIsDone") return "admin sees Done";
  if (/^ABackup/.test(a)) return a === "ABackupIsRestoredHere" ? "restored here, record brought up to date first" : "machine lost, restored on a new one";
  return words(a, from, to);
};
export const group = (v) => (v.sam[1] !== "not restored" ? "restored" : v.power ? "on" : "stopped");
export const colors = { restored: "purple", on: "teal", stopped: "tan" };
