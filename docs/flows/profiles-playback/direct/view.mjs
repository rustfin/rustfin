// Chart words for Direct.tla.
export const title = "Signing in as yourself, or with the household password";
const where = { "signed out": "Signed out", picker: "Who's watching?", Ella: "Ella's profile", Ben: "Ben's profile", Sam: "Sam's profile (no password)", Mum: "Mum's profile" };
export const state = (v) => v.via === "Ella's password" ? `${v.phone} on Ella's own sign-in` : where[v.phone];
const words = {
  EllaSignsInWithHerOwnPassword: "Ella's own name and password", TheHouseholdPasswordIsTyped: "household password",
  EllaSwitchesToBen: "Ella switches to Ben", BackToThePicker: "back, with a grown-up's PIN if locked", ThePhoneSignsOut: "sign out",
};
const pick = { Ella: "Ella is picked", Ben: "Ben is picked", Sam: "Sam is picked", Mum: "Mum, with her PIN or password" };
export const step = (a, f, t) => words[a] ?? pick[t.phone];
export const group = (v) => (v.via === "" ? "signed out" : v.via === "Ella's password" ? "own sign-in" : "household sign-in");
export const colors = { "signed out": "tan", "own sign-in": "teal", "household sign-in": "blue" };
