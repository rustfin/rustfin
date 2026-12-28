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
  const title = track.title?.toLowerCase() ?? "";
  // Each in our words, and then as files call it.
  const kinds = (
    "channels" in track
      ? [track.is_commentary && [m.tracks_commentary(), "commentary"], [channels(track.channels)]]
      : [
          track.is_forced && [m.tracks_forced(), "forced"],
          track.is_for_deaf && [m.tracks_for_deaf(), "sdh", "cc"],
        ]
  ).filter((kind) => !!kind);
  // Many titles say nothing more than that, such as "Stereo" or "English (SDH)".
  const rest = [language, ...kinds.flat()].reduce(
    (rest, known) => rest.replaceAll(known.toLowerCase(), ""),
    title,
  );
  const saysMore = /[\p{L}\p{N}]/u.test(rest);
  const ours = kinds.map(([words]) => words!);
  const about = saysMore
    ? [track.title, ...ours.filter((words) => !title.includes(words.toLowerCase()))]
    : ours;
  return { language, about: about.join(" · ") };
}

/** A film can have dozens: those in the language of the page come first, and the others by their name. */
export function inOrder(subtitles: Subtitle[]) {
  const { lang } = document.documentElement;
  const { compare } = new Intl.Collator(lang);
  const rank = ({ language }: Subtitle) => {
    if (!language) return 3;
    if (language === lang) return 0;
    return language.split("-")[0] === lang.split("-")[0] ? 1 : 2;
  };
  const name = ({ language }: Subtitle) => (language ? nameOf(language) : "");
  return [...subtitles].sort((a, b) => rank(a) - rank(b) || compare(name(a), name(b)));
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
