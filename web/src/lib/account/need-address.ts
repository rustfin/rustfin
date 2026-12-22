// Whether a link made here would lead anyone else to this server.
import { Problem } from "../problem.ts";
import { ask } from "../session.svelte.ts";

const THIS_MACHINE = /^(.+\.)?localhost$|^(127|0)(\.\d+){3}$|^\[::1\]$/;

/**
 * Before a link is made, because a new reset link ends an older one that works. A setting counts from
 * the next start, so one that waits for that is no address yet.
 */
export async function needAddress() {
  if (!THIS_MACHINE.test(location.hostname)) return;
  const settings = await ask((client) => client.listSettings());
  const address = settings.find((setting) => setting.name === "http.public_address");
  if (!address?.value || address.after_restart) throw new Problem("only_this_machine");
}
