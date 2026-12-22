// Chart words for SetupCode.tla.
export const title = "The setup code, from first start to finished setup";
export const state = (v) => {
  if (v.stage === "not started") return "Not started yet";
  if (v.stage === "claimed") return v.told ? "Set up for good: 'already set up, sign in'" : "Set up, the code is dead";
  const you = !v.note ? "you have no code yet" : v.note === v.live ? "you have a working code" : v.told ? "your code is refused" : "the code you wrote down no longer works";
  return `Waiting for setup, ${you}${v.console === v.live ? (v.again ? ", restarted, console shows the same code" : "") : v.console ? ", console shows a dead code" : ", console shows none"}`;
};
export const step = (a) => ({ TheServerStartsForTheFirstTime: "first start, the console shows the code", TheServerRestarts: "the server restarts",
  YouReadTheConsole: "you read the console", YouRunTheCommand: "you run rustfin setup-code", YouFinishSetupWithTheCode: "you finish setup with the code",
  YourCodeIsRefused: "you type the code", YouTryTheCodeOrTheCommandAgain: "someone tries the code or the command again" })[a];
export const group = (v) => (v.stage === "claimed" ? "done" : v.note ? "code" : "wait");
export const colors = { done: "teal", code: "blue", wait: "tan" };
