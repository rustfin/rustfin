// Names the screen for this address.
import { loadScreen } from "#lib/screens.ts";
import { needNobody } from "#lib/session.svelte.ts";

export async function load({ url }) {
  await needNobody(url);
  return loadScreen("sign-in");
}
