// Chart words for TwoLinks.tla.
export const title = "Reset links and a password changed another way";
export const state = (v) => {
  const open = [v.link1 === "open" && "first", v.link2 === "open" && "second"].filter(Boolean);
  const links = open.length === 2 ? "both links work" : open.length ? `only the ${open[0]} link works` : "no link works";
  if (v.changedBack) return "A leftover link changed her newer password";
  return v.password === "old" ? `Old password, ${links}` : `New password, ${links}${v.oldDevice ? ", an old device is still signed in" : ", old devices are signed out"}`;
};
export const step = (a) => ({ TheAdminSendsALink: "an admin sends a link", TheAdminSendsASecondLink: "an admin sends a second link", TheFirstLinkIsUsed: "she sets a password from the first link",
  TheSecondLinkIsUsed: "she sets a password from the second link", SheChangesItInHerSettings: "she changes it in her settings", ALinkRunsOutOrIsCancelled: "it runs out or is cancelled", Done: "end" })[a];
export const group = (v) => (v.password === "new" ? "new" : "old");
export const colors = { new: "teal", old: "blue" };
