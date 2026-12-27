// The secret of a link that someone was sent: it comes after the # in the address, and leaves it at once.
const PAGES = /^\/(join|outside-check|set-password)\/?$/;

let secret = "";

/** Before the router starts: it would keep the address as it was. */
export function hideSecret() {
  if (!PAGES.test(location.pathname)) return;
  secret = location.hash.slice(1);
  if (secret) history.replaceState(history.state, "", location.pathname + location.search);
  // Another link opened in this tab changes only this part, and the browser would load nothing.
  addEventListener("hashchange", () => location.hash && location.reload());
}

/**
 * Gives it out once, so only the page on the screen has it. The app keeps it nowhere else: what a browser
 * stores for a tab can end up on the disk, and whoever has the link can open it again. The browser itself may
 * still have it: Firefox puts the first address in its history before this runs.
 */
export function takeSecret() {
  const taken = secret;
  secret = "";
  return taken;
}
