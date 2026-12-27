// The way back to the page that someone came from.

/** For a link to the page before: one step back, where everything is as they left it. */
export function goBack(event: MouseEvent) {
  // These open another tab or window.
  if (event.ctrlKey || event.metaKey || event.shiftKey) return;
  event.preventDefault();
  history.back();
}
