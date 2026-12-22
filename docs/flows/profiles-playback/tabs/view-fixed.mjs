// Chart words for Tabs.tla, fixed. Dad and Sam are merged: both directions act the same once the fix is in.
export const title = "Two tabs on one computer, one of them switches profile";
export const state = (v) => (v.first === v.now ? "Both tabs show the current person" : "First tab still shows the last person")
  + (v.press === "none" ? "" : v.press === v.now ? ", press for the current person on its way" : ", press for the last person on its way");
const words = {
  TheSecondTabSwitchesToSam: "second tab switches person", DadsPinInTheSecondTab: "second tab switches person",
  SomeonePressesInTheFirstTab: "press in the first tab", TheFirstTabReloads: "first tab reloads",
};
export const step = (a, f, t) => a === "ThePressArrives" ? (t.result === "refused" ? "refused, first tab reloads" : "done, saved for the right person") : words[a];
export const group = (v) => (v.first === v.now ? "tabs agree" : "tabs differ");
export const colors = { "tabs agree": "teal", "tabs differ": "yellow" };
