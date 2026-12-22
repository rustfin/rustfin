// Chart words for Stuck.tla, fixed: the TV and Mum side by side.
export const title = "A TV locked on Sam's profile, and Mum, the only grown-up in the house";
const where = { locked: "Locked on Sam", picker: "Who's watching?", "signed out": "Signed out" };
export const state = (v) => ({ "The TV": where[v.tv],
  Mum: v.mum !== "on" ? "Switched off or removed, unlocks nothing" : v.pin === "works" ? "PIN and password work" : "PIN stopped, password works" });
const words = {
  SamIsPicked: "Sam is picked", MumUnlocksWithHerPin: "Mum's PIN", MumUnlocksWithHerPassword: "Mum's password",
  SignOut: "sign out, always allowed", TheHouseholdPasswordIsTyped: "household password",
  MumsPinStopsAfterTooManyWrongTries: "too many wrong PINs", ABackupIsRestoredAndMumsPinHadChanged: "backup restored, PIN had changed",
  TheAdminSwitchesMumOff: "admin switches Mum off or removes her", TheAdminRemovesMum: "admin switches Mum off or removes her",
};
export const step = (a) => words[a];
