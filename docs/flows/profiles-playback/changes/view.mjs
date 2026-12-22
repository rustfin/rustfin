// Chart words for Changes.tla.
export const title = "Dad changes Ella's profile while the TV is on it";
const kind = { kids: "kids' profile", regular: "regular profile", admin: "admin profile" };
export const state = (v) => v.tv === "picker" ? `Who's watching? (Ella: ${kind[v.ella]})`
  : `On Ella's ${kind[v.ella]}, ${v.lock ? "locked" : "not locked"}` + (v.ella === "admin" ? (v.proved ? ", PIN typed" : ", no PIN typed") : "");
const change = { kids: "Dad sets a rating cap", regular: "Dad makes her regular", admin: "Dad makes her an admin" };
export const step = (a, f, t) => a === "EllaIsPicked" ? (f.ella === "admin" ? "Ella, with PIN or password" : "Ella is picked")
  : a === "BackToThePicker" ? (f.lock ? "a grown-up's PIN" : "back to Who's watching?") : change[t.ella];
export const group = (v) => (v.tv === "picker" ? "picker" : kind[v.ella]);
export const colors = { picker: "blue", "kids' profile": "yellow", "regular profile": "teal", "admin profile": "purple" };
