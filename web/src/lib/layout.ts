// Chooses between the normal and the TV layout.

const KEY = "rustfin-layout";

/**
 * `?layout=tv` in the address turns the TV layout on, `?layout=normal` off, and this browser remembers it:
 * typing on a TV is slow, and nothing a TV browser says about itself can be trusted.
 */
export function chooseLayout() {
  const asked = new URL(location.href).searchParams.get("layout");
  let layout = asked;
  try {
    if (asked) localStorage.setItem(KEY, asked);
    layout ??= localStorage.getItem(KEY);
  } catch {
    // Storage is switched off in this browser: the address still works, it just isn't remembered.
  }
  if (layout === "tv") document.documentElement.dataset.layout = "tv";
}

export const isTv = () => document.documentElement.dataset.layout === "tv";
