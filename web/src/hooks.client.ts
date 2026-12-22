// Runs once, before the first screen.
import { chooseLayout } from "#lib/layout.ts";
import { replaceScreen } from "#lib/screens.ts";
import { addPanel } from "#lib/spots.ts";
import { applyTheme } from "#lib/theme.ts";

chooseLayout();

// The parts of the running app that can be replaced. Not a promise to anyone yet: it can still change.
const rustfin = { addPanel, applyTheme, replaceScreen };
declare global {
  interface Window {
    rustfin: typeof rustfin;
  }
}
window.rustfin = rustfin;
