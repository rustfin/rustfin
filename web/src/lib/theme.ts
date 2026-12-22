// Changes the look of the running app.

/** Takes the names in theme.css and ignores the rest, so a theme can't reach any other style. */
export function applyTheme(theme: Record<string, string>) {
  const root = document.documentElement;
  const known = getComputedStyle(root);
  for (const [name, value] of Object.entries(theme)) {
    if (name.startsWith("--rf-") && known.getPropertyValue(name))
      root.style.setProperty(name, value);
  }
}
