// What the sounds and subtitles of a film are called.
import type { Sound, Subtitle } from "@rustfin/toolkit";
import { m } from "#messages";

const channels = (count: number) =>
  ({ 1: m.tracks_mono(), 2: m.tracks_stereo(), 6: "5.1", 8: "7.1" })[count] ??
  m.tracks_channels({ count });

/** Its language, and what else there is to say about it. */
export function wordsOf(track: Sound | Subtitle) {
  const names = new Intl.DisplayNames(document.documentElement.lang, { type: "language" });
  const language = track.language ? names.of(track.language)! : m.tracks_unknown();
  // Many files call them only by their language.
  const title = track.title?.toLowerCase() === language.toLowerCase() ? undefined : track.title;
  const kinds =
    "channels" in track
      ? [track.is_commentary && m.tracks_commentary(), channels(track.channels)]
      : [track.is_forced && m.tracks_forced(), track.is_for_deaf && m.tracks_for_deaf()];
  return { language, about: [title, ...kinds].filter(Boolean).join(" · ") };
}

/** On one line, for the browser's own menu. */
export function labelOf(track: Subtitle) {
  const { language, about } = wordsOf(track);
  return about ? `${language} · ${about}` : language;
}
