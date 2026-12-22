// Chart words for Grownup.tla.
export const title = "The family TV: who can open which profile";
const where = { "signed out": "Signed out", picker: "Who's watching?", Sam: "Sam's kids' profile (locked)", Mum: "Mum's profile", Dad: "Dad's admin profile" };
const who = { "": "", "grown-up": "", "child who opened it": ", opened by the child", "child who found it open": ", the child found it open" };
export const state = (v) => where[v.tv] + who[v.by] + (v.left ? ", nobody there for hours" : "");
const words = {
  SomeoneTypesTheHouseholdPassword: "household password typed", SamIsPicked: "Sam is picked", TheChildPicksMum: "child taps Mum, nothing is asked",
  MumOpensHerProfile: "Mum types her PIN or password", DadOpensHisWithHisPin: "Dad types his PIN",
  AGrownUpUnlocksWithPinOrPassword: "a grown-up's PIN or password", SomeoneGoesBackToThePicker: "back to Who's watching?",
  TheDeviceIsSignedOut: "device signs out", TheGrownUpWalksAwayForHours: "left alone for hours", TheChildSitsDownHoursLater: "child sits down",
};
export const step = (a) => words[a];
export const group = (v) => ({ Sam: "kids' profile", Mum: "grown-up's profile", Dad: "grown-up's profile", picker: "picker", "signed out": "signed out" })[v.tv];
export const colors = { "signed out": "tan", picker: "blue", "kids' profile": "yellow", "grown-up's profile": "teal" };
