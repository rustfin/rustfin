// Chart words for Household.tla.
export const title = "A device on the household sign-in, and Sam's profile";
const off = (v) => [!v.homeOn && "household sign-in off", !v.samOn && "Sam off"].filter(Boolean).join(", ");
const where = { "signed out": "Signed out", picker: "On Who's watching?", "in Sam": "Watching as Sam" };
export const state = (v) => where[v.device] + (off(v) ? ` (${off(v)})` : "");
const words = {
  TheHouseholdSignsIn: "household signs in", SomeonePicksSam: "picks Sam", BackToThePicker: "back to Who's watching?",
  TheDeviceSignsOut: "device signs out", SamIsSwitchedOff: "admin switches Sam off", SamIsSwitchedOn: "admin switches Sam on",
  TheHouseholdSignInIsSwitchedOff: "admin switches the household sign-in off", TheHouseholdSignInIsSwitchedOn: "admin switches the household sign-in on",
};
export const step = (a) => words[a];
export const group = (v) => v.device;
export const colors = { "signed out": "tan", picker: "blue", "in Sam": "teal" };
