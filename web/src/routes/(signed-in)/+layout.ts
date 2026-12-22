// Every page in this folder needs someone who is signed in.
import { needSignIn } from "#lib/session.svelte.ts";

export const load = ({ url }) => needSignIn(url);
