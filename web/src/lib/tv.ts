// Arrow keys for the TV layout, the only one that loads this file. They move the browser's own focus.
import {
  getCurrentFocusKey,
  init,
  ROOT_FOCUS_KEY,
  setFocus,
  setKeyMap,
  SpatialNavigation,
} from "@noriginmedia/norigin-spatial-navigation-core";

const STOPS =
  "a[href], button:enabled, input:enabled, select:enabled, textarea:enabled, video[controls], [tabindex]:not([tabindex='-1'])";

const keys = new Map<Element, string>();
let made = 0;

init({ shouldFocusDOMNode: true });
// Browsers already press what has focus, and Norigin would stop them.
setKeyMap({ enter: [] });

/** Tells Norigin what is on the screen now, so no screen or plugin panel has to do it. */
function look() {
  // Behind an open dialog nothing can be reached. The one for the password comes last, and opens on top.
  const front = [...document.querySelectorAll("dialog:modal")].at(-1) ?? document;
  const stops = [...front.querySelectorAll<HTMLElement>(STOPS)];
  const shown = stops.filter((node) => node.getClientRects().length > 0);
  for (const [node, focusKey] of keys) {
    if (shown.includes(node as HTMLElement)) continue;
    SpatialNavigation.removeFocusable({ focusKey });
    keys.delete(node);
  }
  for (const node of shown) {
    if (keys.has(node)) continue;
    const focusKey = `stop-${made++}`;
    keys.set(node, focusKey);
    const nothing = () => {};
    SpatialNavigation.addFocusable({
      focusKey,
      node,
      parentFocusKey: ROOT_FOCUS_KEY,
      focusable: true,
      trackChildren: false,
      saveLastFocusedChild: false,
      isFocusBoundary: false,
      autoRestoreFocus: false,
      forceFocus: false,
      onArrowPress: () => true,
      onArrowRelease: nothing,
      onEnterPress: nothing,
      onEnterRelease: nothing,
      onFocus: nothing,
      onBlur: nothing,
      onUpdateFocus: nothing,
      onUpdateHasFocusedChild: nothing,
    });
  }
  return shown;
}

/** Puts the focus on the first stop, unless it is on one already. */
export function focusFirst() {
  const shown = look();
  if (!keys.has(document.activeElement!)) shown[0]?.focus();
}

/** Whether the key still has text to move through in a field. */
function movesInText(field: Element, key: string) {
  if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement)) return false;
  const { selectionStart: start, selectionEnd: end } = field;
  if (key === "ArrowLeft") return !!end;
  return key === "ArrowRight" && start !== null && start < field.value.length;
}

// What had the focus can go away: a removed row, or a page that came in after the first look.
new MutationObserver(() => {
  if (document.activeElement === document.body) focusFirst();
}).observe(document.body, { childList: true, subtree: true });

// Before Norigin sees the key.
window.addEventListener(
  "keydown",
  (event) => {
    // A remote has no space bar, and Enter on a box or an answer would send its form.
    if (event.key === "Enter" && (event.target as Element).matches("[type='checkbox'], [type='radio']")) {
      event.preventDefault();
      (event.target as HTMLElement).click();
    }
    if (!event.key.startsWith("Arrow")) return;
    look();
    const at = document.activeElement!;
    // In a film these jump back and ahead: the page that plays it does that.
    if (at instanceof HTMLVideoElement && ["ArrowLeft", "ArrowRight"].includes(event.key)) return;
    const focusKey = keys.get(at);
    if (focusKey && !movesInText(at, event.key)) {
      // The focus may have moved without Norigin: by a click, or by the screen itself.
      if (focusKey !== getCurrentFocusKey()) void setFocus(focusKey);
      return;
    }
    event.stopImmediatePropagation();
    if (focusKey) return;
    event.preventDefault();
    focusFirst();
  },
  { capture: true },
);
