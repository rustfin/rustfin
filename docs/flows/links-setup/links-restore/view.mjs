// Chart words for LinksRestore.tla.
export const title = "A restore while an invite link is out";
export const state = (v) => {
  if (v.late) return "Joined through a link the restore had cancelled";
  const who = v.joined ? "the person has joined" : v.request === "checked" ? "Join pressed, not saved yet" : v.link === "open" ? "the invite works" : "the invite is dead";
  if (v.server === "before") return `Before the restore: ${who}`;
  if (v.server !== "restored") return `Backup in place, links not cancelled yet: ${who}`;
  const gone = v.lost && !v.joined ? (v.told ? ", the admin sees whose account is gone" : ", nobody is told whose account is gone") : "";
  return `Restored: ${v.request === "refused" ? "the page says 'ask for a new invite'" : who}${gone}`;
};
export const step = (a) => ({ TheyPressJoin: "press Join", TheyTryADeadLink: "open the invite", TheirAccountIsSaved: "the account is saved", TheAdminCancels: "the admin cancels the invite",
  TheBackupGoesInPlace: "an older backup is restored", TheRestoreCancelsOpenLinks: "the restore cancels open links", TheServerCrashesAndStartsAgain: "the server crashes and starts again", Done: "end" })[a];
export const group = (v) => (v.server === "before" ? "before" : v.server === "restored" ? "after" : "between");
export const colors = { before: "blue", between: "orange", after: "teal" };
