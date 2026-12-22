// Chart words for ReusedNumber.tla.
export const title = "Ana is removed, Ben is added, an old backup is restored";
const gone = (v) => [...v.removed].includes("Ana");
export const state = (v) => {
  const ana = gone(v) ? { absent: "Ana removed", off: "Ana removed, listed as switched off", on: "Ana removed, but back on" }[v.ana] : { on: "Ana on", off: "Ana switched off by mistake", absent: "Ana missing" }[v.ana];
  return ana + (v.ben === "on" ? ", Ben on" : "");
};
export const step = (a) => ({ TheAdminRemovesAna: "admin removes Ana", TheAdminAddsBen: "admin adds Ben", TheAdminRemovesBen: "admin removes Ben",
  TheAdminLetsAnaBackIn: "admin lets Ana back in", TheOldBackupIsRestored: "the old backup is restored" })[a];
export const group = (v) => (gone(v) ? "removed" : "on");
export const colors = { removed: "orange", on: "teal" };
