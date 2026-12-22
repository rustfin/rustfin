// The fixed chart: "typing the password" is folded into "nobody signed in", because a late sign-in now changes nothing.
import * as v from "./view.mjs";
export { group, colors, title } from "./view.mjs";
export const state = (x) => v.state(x).replace("On, signing in", "On, nobody signed in");
export const step = (a, from, to) => (a === "TheSignInIsSaved" && to.session === "ok" ? "signs in (password and on/off checked again at the end)" : v.step(a, from, to));
