// Chart words for Guesses.tla.
export const title = "A child guessing a grown-up's PIN (2 free tries in this small model)";
export const state = (v) => v.device === "picker" ? "Unlocked" : `Locked, ${v.truth === 0 ? "no" : v.truth} wrong ${v.truth === 1 ? "PIN" : "PINs"}`
  + (v.waiting ? ", PIN must wait" : v.truth > v.seen ? ", count started over" : "");
const words = {
  TheChildGuessesWrong: "wrong PIN", TheChildSignsOutAndBackInOrTriesAnotherDevice: "signs out and in, or tries another device",
  TheWaitEnds: "the wait ends", AGrownUpTypesThePin: "right PIN", AGrownUpTypesThePassword: "password", SamIsPicked: "Sam is picked",
};
export const step = (a) => words[a];
export const group = (v) => (v.device === "picker" ? "unlocked" : v.waiting ? "only the password works" : "locked");
export const colors = { unlocked: "blue", "only the password works": "orange", locked: "yellow" };
