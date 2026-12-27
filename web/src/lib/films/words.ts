// The words for what is known about a film, and for whether it can be played.
import type { CanPlay } from "@rustfin/toolkit";
import { m } from "#messages";

/** In a word or two. None for a film that plays. */
export const STATES: Partial<Record<CanPlay, () => string>> = {
  needs_ffmpeg: m.film_needs_ffmpeg,
  offline: m.film_offline,
  broken: m.film_broken,
};

/** For a film that comes in parts. */
export const partOf = ({ part }: { part?: number | null }) => part && m.film_part({ part });

/** How long a film is. */
export function lengthOf(ms: number) {
  const minutes = Math.max(Math.round(ms / 60_000), 1);
  const [hours, rest] = [Math.floor(minutes / 60), minutes % 60];
  return hours ? m.film_hours({ hours, minutes: rest }) : m.film_minutes({ minutes });
}
