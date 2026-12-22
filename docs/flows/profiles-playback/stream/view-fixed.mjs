// Chart words for Stream.tla, fixed. Hides closing the app before a pass exists or after it ended, a restart that only repeats the start,
// losing access when no video is going out, and getting it back while the player is still open.
export const title = "One film on Mum's phone, from Play to the end of its video pass";
export const state = (v) => {
  if (!v.may) return "May not watch now: no video";
  if (v.start === "checked") return "Starting, or picking up where she was";
  if (v.pass === "works") return { playing: "Playing", paused: "Paused", closed: "App closed, pass still open" }[v.screen];
  if (v.screen === "closed") return "Not playing";
  if (v.why === "admin stop" || v.why === "not allowed") return "The player says why it stopped";
  return v.screen === "paused" ? "Paused, pass ended" : "Starting, or picking up where she was";
};
const words = {
  MumPressesPlay: "Mum presses play", TheStreamStarts: "the server gives a pass", MumPauses: "pause", MumPressesPlayAfterAPause: "play",
  MumClosesTheApp: "app closed", NothingIsHeardForALongTime: "2 hours of silence", SheSignsOutOrSwitchesOrLosesAccess: "signs out, switches or loses access",
  SheMayWatchAgain: "may watch again", TheAdminStopsTheStream: "admin stops it", ThePlayerShowsWhyItStopped: "OK",
};
export const step = (a, f, t) => {
  if (a === "TheServerRestarts") return null;
  if (a === "MumClosesTheApp" && f.pass !== "works") return null;
  if (a === "SheSignsOutOrSwitchesOrLosesAccess" && f.pass !== "works") return null;
  if (a === "SheMayWatchAgain" && state(t) !== "Not playing") return null;
  return words[a] ?? null;
};
export const group = (v) => (!v.may ? "not allowed" : v.pass === "works" && v.start === "none" ? "video can flow" : "no video");
export const colors = { "video can flow": "teal", "no video": "tan", "not allowed": "orange" };
