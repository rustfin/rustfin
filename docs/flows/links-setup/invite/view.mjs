// Chart words for InviteOnce.tla. The two tabs are interchangeable, so labels say "a tab", not which one.
export const title = "An invite link, two tabs, a preview and an admin who cancels";
const any = (v, ...s) => Object.values(v.tab).some((t) => s.includes(t));
export const state = (v) => {
  if (v.accounts === 2) return "Two accounts from one invite";
  if (v.accounts === 1) {
    if (v.link === "open") return "Joined, but the link still works";
    if (v.link !== "used") return v.link === "cancelled" ? "Joined, though the admin was told 'cancelled'" : "Joined just as the link ran out";
    if (!any(v, "in", "refused") && any(v, "no answer")) return "Joined, but the answer got lost";
    if (any(v, "form", "sent", "no answer")) return "Joined, a second tab still shows the form";
    if (any(v, "refused")) return "Joined, another try is told 'already used. Was that you? Sign in'";
    return "Joined, the link is used up";
  }
  if (v.link === "open") return any(v, "sent", "checked", "made") ? "Join pressed" : any(v, "form", "no answer") ? "Form open, link still works" : "Link sent, still works";
  const word = v.link === "used" ? "Link used up, nobody joined" : "Link is dead: cancelled or ran out";
  if (any(v, "form", "sent", "checked", "no answer")) return `${word}, form still open in a tab`;
  return any(v, "refused") ? `${word}, the page says so` : word;
};
export const step = (a) => ({ AMessengerLoadsAPreview: "a messenger loads a preview", YouOpenTheLink: "you open the link", YouOpenADeadLink: "you open the link",
  YouPressJoin: "press Join", TheServerRefuses: "Join is refused", TheServerChecksTheLink: "the link is checked", TheServerMakesTheAccount: "the account is saved",
  TheServerMarksTheLinkUsed: "the link is marked used", TheServerJoinsYouInOneStep: "account saved and link used up together", TheAnswerGetsLost: "saved, but the answer gets lost",
  TheServerCrashes: "the server crashes", TheAdminCancels: "the admin cancels", TheLinkRunsOut: "the link runs out", Done: "end" })[a];
export const group = (v) => (v.accounts ? "joined" : v.link === "open" ? "open" : "dead");
export const colors = { joined: "teal", open: "blue", dead: "tan" };
