// What the sounds and subtitles of a film are called.
import type { Sound, Subtitle } from "@rustfin/toolkit";
import { m } from "#messages";

const channels = (count: number) =>
  ({ 1: m.tracks_mono(), 2: m.tracks_stereo(), 6: "5.1", 8: "7.1" })[count] ??
  m.tracks_channels({ count });

function nameOf(language: string) {
  const names = new Intl.DisplayNames(document.documentElement.lang, { type: "language" });
  try {
    return names.of(language)!;
  } catch {
    // It throws for what can't be a language, and the film has to play all the same.
    return language;
  }
}

function describe(track: Sound | Subtitle) {
  const language = track.language ? nameOf(track.language) : m.tracks_unknown();
  // Many files call them only by their language.
  const title = track.title?.toLowerCase() === language.toLowerCase() ? undefined : track.title;
  const kinds =
    "channels" in track
      ? [track.is_commentary && m.tracks_commentary(), channels(track.channels)]
      : [track.is_forced && m.tracks_forced(), track.is_for_deaf && m.tracks_for_deaf()];
  return { language, about: [title, ...kinds].filter(Boolean).join(" · ") };
}

/**
 * Of each its language, what else there is to say about it, and both as `label` on one line, for the browser's own
 * menu. Those that would read the same get a number, from the second one on.
 */
export function wordsOf(tracks: (Sound | Subtitle)[]) {
  const seen = new Map<string, number>();
  return tracks.map((track) => {
    let { language, about } = describe(track);
    const key = JSON.stringify([language, about]);
    const count = (seen.get(key) ?? 0) + 1;
    seen.set(key, count);
    if (count > 1) language += ` ${count}`;
    return { language, about, label: about ? `${language} · ${about}` : language };
  });
}
