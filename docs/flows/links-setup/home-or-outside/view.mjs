// Chart words for HomeOrOutside.tla.
export const title = "Who gets the setup page";
const by = { straight: "straight to the server", "straight, faked header": "with a faked 'I am at home' header", "listed proxy": "through a proxy listed in the settings",
  "unlisted proxy": "through a proxy not listed in the settings", "home internet address": "using a public IPv6 address", Tailscale: "over their own Tailscale",
  "hidden address": "through something that hides the address" };
export const state = (v) => {
  if (!v.answer) return `${v.who === "home" ? "Owner" : "Stranger outside"}, ${by[v.way]}`;
  if (v.answer === "setup page") return v.who === "home" ? "Owner sees the setup page" : "Stranger sees the setup page, still needs the code";
  if (v.answer === "claimed") return "Owner has set up the server";
  if (v.answer === "refused: list your proxy") return `${v.who === "home" ? "Owner" : "Stranger"} is refused: 'add this proxy to trusted proxies'`;
  return v.who === "home" ? "Owner is refused: 'only from home'" : "Stranger is refused: 'only from home'";
};
export const step = (a) => ({ TheServerAnswers: "opens the setup page", TheOwnerListsTheProxy: "lists the proxy in the settings file", TheOwnerEntersTheCode: "enters the code and finishes", Done: "end" })[a];
export const group = (v) => (v.who === "home" ? "owner" : "stranger");
export const colors = { owner: "blue", stranger: "orange" };
