// Chart words for Stuck.tla.
export const title = "A TV locked on Sam's profile, and Mum, the only grown-up in the house";
const ways = (v) => v.mum === "removed" ? "Mum removed" : v.mum === "off" ? "Mum switched off"
  : v.pin === "works" ? "Mum's PIN works" : v.hasPw ? "PIN stopped, password works" : "PIN stopped, no password";
const where = { locked: "Locked on Sam", picker: "Who's watching?", "signed out": "Signed out" };
export const state = (v) => v.offOpened ? "Unlocked by switched-off Mum" : `${where[v.tv]} (${ways(v)})`;
const words = {
  SamIsPicked: "Sam is picked", MumUnlocksWithHerPin: "Mum's PIN", MumUnlocksWithHerPassword: "Mum's password",
  SignOut: "sign out", TheHouseholdPasswordIsTyped: "household password",
  MumsPinStopsAfterTooManyWrongTries: "too many wrong PINs", ABackupIsRestoredAndMumsPinHadChanged: "backup restored",
  TheAdminSwitchesMumOff: "admin switches Mum off", TheAdminRemovesMum: "admin removes Mum",
};
export const step = (a) => words[a];
export const group = (v) => v.tv;
export const colors = { "signed out": "tan", picker: "blue", locked: "yellow" };
