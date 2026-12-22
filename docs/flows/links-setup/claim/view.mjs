// Chart words for Claim.tla. The two browsers are interchangeable, so labels count them instead of naming them.
export const title = "Two browsers finish setup at once";
const n = (v, p) => ["left", "right"].filter((b) => v.page[b] === p).length;
const idle = (v) => !v.busy.left && !v.busy.right;
export const state = (v) => {
  if (v.admins.length === 2) return "Two admins were made";
  if (v.admins.length === 0) return n(v, "sending") === 2 ? "Both pressed Finish" : n(v, "sending") ? "One pressed Finish" : n(v, "no answer") ? "No answer, no admin yet, setup still open" : "Setup is open, no admin yet";
  if (v.open) return idle(v) ? "An admin exists but setup is still open" : "Admin made, setup not closed yet";
  const w = v.admins[0], l = w === "left" ? "right" : "left";
  if (v.page[w] === "no answer") return "The admin exists but the answer got lost";
  if (v.page[w] === "already set up") return "The admin is told 'already set up, sign in', and can";
  return (v.page[w] === "sending" ? "One admin made, setup closed" : "One browser is the admin") + (v.page[l] === "already set up" ? ", the other is told 'already set up'" : "");
};
export const step = (a) => ({ YouPressFinish: "press Finish", TheServerSaysAlreadySetUp: "the other one is refused", TheServerChecksTheCode: "the code is checked",
  TheServerMakesTheAdmin: "the admin account is saved", TheServerClosesSetup: "setup is closed", TheServerDoesItInOneStep: "admin saved and setup closed together",
  TheAnswerArrives: "the answer arrives", TheServerCrashesAndStartsAgain: "the server crashes and starts again", YouReload: "reload the page", Done: "end" })[a];
export const group = (v) => (v.admins.length === 0 ? "open" : v.open ? "between" : "closed");
export const colors = { open: "blue", between: "orange", closed: "teal" };
