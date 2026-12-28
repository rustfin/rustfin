// The words for what is known about a film, a series or an episode, and for whether it can be played.
import type { CanPlay, InSeries, TitleInList, TitleKind } from "@rustfin/toolkit";
import { m } from "#messages";

/** In a word or two. None for a film that plays. */
export const STATES: Partial<Record<CanPlay, () => string>> = {
  needs_ffmpeg: m.film_needs_ffmpeg,
  offline: m.film_offline,
  broken: m.film_broken,
};

/** Which of films and series a text is about. */
export function whatOf(kinds: readonly TitleKind[]): keyof typeof WHAT {
  if (kinds.includes("film") && kinds.includes("series")) return "both";
  return kinds.includes("series") ? "series" : "film";
}

export const WHAT = { film: m.films_title, series: m.films_series, both: m.films_both };

/** From when to when a series was made. */
export const yearsOf = ({ year, last_year }: Pick<TitleInList, "year" | "last_year">) =>
  year && last_year && last_year !== year
    ? m.series_years({ from: year, to: last_year })
    : (year ?? undefined);

export const seasonOf = (season: number | null | undefined) =>
  season == null
    ? m.series_other()
    : season
      ? m.series_season({ season })
      : m.series_specials();

/** One, or the first and the last of those in its file. None for a video that is no episode. */
export const numberOf = ({ episode, last_episode }: InSeries) =>
  episode != null && last_episode != null
    ? m.series_range({ first: episode, last: last_episode })
    : episode;

/** Where an episode is in its series, in a few signs. */
export function placeIn(series: InSeries) {
  const [season, episode] = [series.season, numberOf(series)];
  if (season == null || episode == null) return;
  return season ? m.series_at({ season, episode }) : m.series_special({ episode });
}

type Named = Pick<TitleInList, "name" | "in_series">;

/** Nobody knows the name of every episode. */
export function nameOf({ name, in_series }: Named) {
  const episode = in_series && numberOf(in_series);
  return name || (episode == null ? (in_series?.series_name ?? "") : m.series_episode({ episode }));
}

/** Where nothing around it says which series it is of. */
export const fullNameOf = ({ name, in_series }: Named) =>
  in_series
    ? [in_series.series_name, placeIn(in_series), name].filter(Boolean).join(" · ")
    : name;

/** For a film that comes in parts. */
export const partOf = ({ part }: { part?: number | null }) => part && m.film_part({ part });

/** A place in a film, as players write it: `42:10`, or `1:02:10`. */
export function placeAt(ms: number) {
  const seconds = Math.floor(ms / 1000);
  const [hours, minutes] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60];
  const two = (count: number) => String(count).padStart(2, "0");
  return `${hours ? `${hours}:${two(minutes)}` : minutes}:${two(seconds % 60)}`;
}

/** For whom it is. Nothing when nobody knows. */
export const ageOf = (title?: { age_rating?: number | null }) =>
  title?.age_rating != null &&
  (title.age_rating ? m.film_age({ age: title.age_rating }) : m.film_all_ages());

/** How long a film is. */
export function lengthOf(ms: number) {
  const minutes = Math.max(Math.round(ms / 60_000), 1);
  const [hours, rest] = [Math.floor(minutes / 60), minutes % 60];
  return hours ? m.film_hours({ hours, minutes: rest }) : m.film_minutes({ minutes });
}
