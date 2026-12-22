// Chart words for Cast.tla.
export const title = "Mum sends a film to the TV, then the tablet goes to Sam";
const who = { Mum: "tablet on Mum", Sam: "tablet on Sam", "signed out": "tablet signed out" };
const film = { playing: "Film playing on the TV", paused: "Film paused on the TV", "switched off": "TV switched off mid-film" };
const ended = { "": "No film yet", "handed over": "Film cut off by the hand-over", "paused too long": "Film cut off by a long pause", restart: "Film cut off by a restart" };
export const state = (v) => `${film[v.tv] ?? ended[v.why] ?? "Film ended"}, ${who[v.tablet]}`;
const words = {
  MumStartsTheFilmOnTheTV: "Mum sends a film to the TV", TheTabletIsHandedToSam: "tablet handed to Sam", AGrownUpUnlocksTheTablet: "a grown-up's PIN",
  TheTabletSignsOut: "tablet signs out", MumSignsInAgain: "Mum signs in", SomeonePausesWithTheTVRemote: "pause on the TV remote",
  SomeonePressesPlayOnTheTVRemote: "play on the TV remote", TheTVIsSwitchedOff: "TV switched off", NothingIsHeardForALongTime: "long silence",
  TheServerRestarts: "server restarts", TheAdminStopsItOrMumLosesAccess: "admin stops it, or Mum loses access",
};
export const step = (a) => words[a];
export const group = (v) => (v.tv === "nothing" ? "no film" : v.tv === "switched off" ? "TV off" : v.tablet === "Sam" ? "tablet on Sam" : "tablet on Mum");
export const colors = { "no film": "tan", "TV off": "orange", "tablet on Sam": "yellow", "tablet on Mum": "teal" };
