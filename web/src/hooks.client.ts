// Runs once, before the first screen.
import type { HandleClientError } from "@sveltejs/kit/hooks";
import { chooseLayout } from "#lib/layout.ts";
import { hideSecret } from "#lib/link-secret.ts";
import { Problem } from "#lib/problem.ts";
import { replaceScreen } from "#lib/screens.ts";
import { addPanel } from "#lib/spots.ts";
import { applyTheme } from "#lib/theme.ts";

chooseLayout();
hideSecret();
// Safari on a phone only shows that something is pressed on a page that listens for touches.
document.addEventListener("touchstart", () => {}, { passive: true });

/** What a page's `load` threw. A server that is away is on the error page already, and is no fault of the app. */
export const handleError: HandleClientError = ({ kind, error }) => {
  if (kind === "unknown" && !(error instanceof Problem)) console.error(error);
};

// The parts of the running app that can be replaced. Not a promise to anyone yet: it can still change.
const rustfin = { addPanel, applyTheme, replaceScreen };
declare global {
  interface Window {
    rustfin: typeof rustfin;
  }
}
window.rustfin = rustfin;
