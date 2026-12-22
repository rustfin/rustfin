// Chart words for Tabs.tla.
export const title = "Two tabs on one computer, one of them switches profile";
export const state = (v) => {
  if (v.result && v.result !== "done" && v.result !== "refused") return v.result;
  const stale = v.first === v.now ? `Both tabs on ${v.now}` : `First tab still shows ${v.first}, device is on ${v.now}`;
  return stale + (v.press === "none" ? "" : v.press === v.first ? ", a press on its way" : `, a press for ${v.press} on its way`);
};
const words = {
  TheSecondTabSwitchesToSam: "second tab picks Sam", DadsPinInTheSecondTab: "Dad's PIN in the second tab",
  SomeonePressesInTheFirstTab: "press in the first tab", TheFirstTabReloads: "first tab reloads",
};
export const step = (a, f, t) => a === "ThePressArrives" ? (t.result === "refused" ? "refused, first tab reloads" : t.result === "done" ? "done" : "it arrives") : words[a];
export const group = (v) => (v.first === v.now ? "tabs agree" : "tabs differ");
export const colors = { "tabs agree": "teal", "tabs differ": "yellow" };
