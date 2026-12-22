// Chart words for Cast.tla, fixed: the TV and the tablet side by side.
export const title = "Mum sends a film to the TV, then the tablet goes to Sam";
const film = { nothing: "No film", playing: "Playing Mum's film", paused: "Paused, for as long as the TV is on", "switched off": "TV switched off mid-film" };
const who = { Mum: "On Mum's profile", Sam: "On Sam's profile, locked", "signed out": "Signed out" };
export const state = (v) => ({ "The TV": film[v.tv], "The tablet": who[v.tablet] });
const words = {
  MumStartsTheFilmOnTheTV: "Mum sends a film to the TV", TheTabletIsHandedToSam: "handed to Sam, the TV carries on", AGrownUpUnlocksTheTablet: "a grown-up's PIN",
  TheTabletSignsOut: "tablet signs out, the TV stops", MumSignsInAgain: "Mum signs in", SomeonePausesWithTheTVRemote: "pause",
  SomeonePressesPlayOnTheTVRemote: "play", TheTVIsSwitchedOff: "TV switched off", NothingIsHeardForALongTime: "long silence",
  TheAdminStopsItOrMumLosesAccess: "admin stops it, or Mum loses access",
};
export const step = (a) => words[a];
