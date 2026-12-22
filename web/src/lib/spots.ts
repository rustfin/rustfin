// The spots reserved for plugin panels. A panel is a custom element, so its author isn't tied to Svelte.

export type SpotName = "sign-in.below";

const panels: Record<SpotName, string[]> = { "sign-in.below": [] };

export const panelsIn = (spot: SpotName) => panels[spot];

/** Shows from the next time a screen with the spot opens. */
export function addPanel(spot: SpotName, element: string) {
  panels[spot].push(element);
}
