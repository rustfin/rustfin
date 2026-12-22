// Chart words for Stream.tla.
export const title = "One film on Mum's phone, from Play to the end of its video pass";
export const state = (v) => {
  if (v.pass === "works" && !v.may) return "Video still goes to someone who may not watch";
  if (v.pass === "works" && v.undone) return "The stopped stream plays again";
  const right = v.may ? "" : ", may not watch now";
  if (v.start === "checked") return "Starting" + (v.undone ? " by itself after an admin stop" : "") + right;
  if (v.pass === "works") return { playing: "Playing", paused: "Paused", closed: "App closed, pass still open" }[v.screen];
  if (v.screen === "closed") return "Not playing" + right;
  if (v.why === "admin stop") return "Stopped by the admin";
  return (v.screen === "paused" ? "Paused, pass ended" : "Pass gone, player waits") + right;
};
const words = {
  MumPressesPlay: "Mum presses play", TheStreamStarts: "the server gives a pass", MumPauses: "pause", MumPressesPlayAfterAPause: "play again",
  MumClosesTheApp: "app closed", NothingIsHeardForALongTime: "long silence", SheSignsOutOrSwitchesOrLosesAccess: "signs out, switches or loses access",
  SheMayWatchAgain: "may watch again", TheAdminStopsTheStream: "admin stops it", TheServerRestarts: "server restarts",
  ThePlayerAsksAgainByItself: "player asks for a new pass", ThePlayerShowsWhyItStopped: "player says why",
};
export const step = (a, f, t) => a === "TheStreamStarts" && t.pass === "ended" ? "refused" : words[a];
export const group = (v) => (v.pass === "works" ? "video can flow" : v.may ? "no video" : "not allowed");
export const colors = { "video can flow": "teal", "no video": "tan", "not allowed": "orange" };
