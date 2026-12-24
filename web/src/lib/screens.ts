// The screens by name. A route only names its screen, so another one can take its place.
import type { Component } from "svelte";

type Load = () => Promise<{ default: Component }>;

const screens = {
  account: () => import("./screens/Account.svelte"),
  join: () => import("./screens/Join.svelte"),
  "outside-check": () => import("./screens/OutsideCheck.svelte"),
  restore: () => import("./screens/Restore.svelte"),
  "set-password": () => import("./screens/SetPassword.svelte"),
  "set-up": () => import("./screens/SetUp.svelte"),
  "sign-in": () => import("./screens/SignIn.svelte"),
} satisfies Record<string, Load>;

export type ScreenName = keyof typeof screens;

const inUse: Record<ScreenName, Load> = { ...screens };

/** For a route's `load`. */
export async function loadScreen(name: ScreenName) {
  return { Screen: (await inUse[name]()).default };
}

/** Shows from the next time a route asks for the screen. */
export function replaceScreen(name: ScreenName, load: Load) {
  inUse[name] = load;
}
