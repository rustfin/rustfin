// Chart words for MadeBy.tla.
export const title = "A link after its maker loses the admin role, or its library is deleted";
export const state = (v) => {
  const what = v.kind === "invite" ? "Invite" : "Reset link for the owner's account";
  const ex = v.maker !== "admin";
  if (v.link === "cancelled") return v.result ? `${what} refused: 'ask an admin for a new link'` : `${what} cancelled with the maker's admin role`;
  if (v.link === "used") return v.result === "owner has a new password" ? "The owner's account has a new password" : `New person joined, ${v.result}`;
  const lib = { there: "", deleted: ", its library is deleted" }[v.lib] ?? ", a new library got the deleted one's number";
  return `${what} open${lib}${ex ? ", its maker is no longer an admin" : ""}`;
};
export const step = (a) => ({ TheMakerStopsBeingAnAdmin: "its maker is demoted, removed or switched off", TheLibraryIsDeleted: "the library is deleted",
  ANewLibraryIsAdded: "a new library is added", SomeoneUsesTheLink: "someone uses the link", SomeoneTriesACancelledLink: "someone uses the link", Done: "end" })[a];
export const group = (v) => (v.link === "used" ? "used" : v.link === "cancelled" ? "dead" : "open");
export const colors = { used: "teal", dead: "tan", open: "blue" };
