<!-- One series: its pictures, what it is about, the episode to go on with, its seasons, and the episodes of one. -->
<script lang="ts" module>
  /** The last episode was started with the button at the top, so the way back leads there and not to the list. */
  let isFromTop = false;
</script>

<script lang="ts">
  import { background, type InSeries } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { afterNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { goBack } from "../films/back.ts";
  import Page from "../films/Page.svelte";
  import Season from "../films/Season.svelte";
  import { wall } from "../films/wall.svelte.ts";
  import { mark } from "../films/watched.ts";
  import { ageOf, nameOf, placeIn, seasonOf, yearsOf } from "../films/words.ts";
  import Frame from "../Frame.svelte";
  import { refusalOf } from "../problem.ts";
  import { ask, Loaded, session } from "../session.svelte.ts";
  import Tabs from "../Tabs.svelte";
  import TopBar from "../TopBar.svelte";
  import TryAgain from "../TryAgain.svelte";

  const id = page.params.id!;
  /** An episode that a search found, or that someone comes from. */
  const wanted = page.url.searchParams.get("episode") ?? undefined;
  let wantedPlace: InSeries | undefined;

  /** Without an answer the page opens as it does for everyone else. */
  const findWanted = (episode: string) =>
    refusalOf(async () => {
      const { in_series } = await ask((client) => client.getTitle(episode, background));
      if (in_series?.series_id === id) wantedPlace = in_series;
    });
  const series = new Loaded(async (options) => {
    const [found] = await Promise.all([
      ask((client) => client.getTitle(id, options)),
      wanted && !wantedPlace && findWanted(wanted),
    ]);
    return found;
  }, "titles_changed");
  const before = session.progressVersion;
  $effect(() => {
    if (session.progressVersion !== before) untrack(() => void series.load(background));
  });

  /** What the wall knows is there at once. */
  let shown = $derived(series.data ?? (series.problem ? undefined : wall.find(id)));
  let isAdmin = $derived(session.me?.account?.role === "admin");
  let seasons = $derived(series.data?.seasons ?? []);
  let watched = $derived(seasons.reduce((sum, season) => sum + season.watched, 0));
  let isWatched = $derived(
    seasons.length > 0 && seasons.every((season) => season.watched === season.episodes),
  );
  let facts = $derived([
    shown && yearsOf(shown),
    ageOf(series.data),
    isWatched && m.film_watched(),
  ]);

  let next = $derived(series.data?.up_next);
  let nextName = $derived(
    next && ((next.episode.in_series && placeIn(next.episode.in_series)) ?? nameOf(next.episode)),
  );
  let why = $derived.by(() => {
    if (!series.data) return;
    if (series.data.can_play !== "yes")
      return isAdmin ? m.series_offline_admin() : m.series_offline_text();
    if (!next) return m.series_empty();
    const episode = nextName!;
    return {
      yes: undefined,
      needs_ffmpeg: isAdmin
        ? m.episode_needs_ffmpeg_admin({ episode })
        : m.episode_needs_ffmpeg_text({ episode }),
      offline: m.episode_offline_text({ episode }),
      broken: m.episode_broken_text({ episode }),
    }[next.episode.can_play];
  });

  /**
   * The season that opens by itself. It stays open when another episode comes next, or marking this one as watched
   * would take it away from under a finger.
   */
  let first = $state<string>();
  $effect.pre(() => {
    if (!seasons.length || seasons.some(({ id }) => id === untrack(() => first))) return;
    const place = wantedPlace ?? next?.episode.in_series;
    const isIt = ({ season }: { season?: number | null }) =>
      !!place && (season ?? null) === (place.season ?? null);
    first = (seasons.find(isIt) ?? seasons[0])?.id;
  });
  let open = $derived(
    seasons.find((season) => season.id === page.url.searchParams.get("season")) ??
      seasons.find((season) => season.id === first),
  );

  let top = $state<Page>();
  let target = $state(wanted);
  let isToTop = $state(false);
  let isFromWall = false;
  afterNavigate((come) => {
    const from = come.from?.url.pathname;
    if (from === "/" && come.type === "link") isFromWall = true;
    // Kept with this place in the history, as on a film's page. Another season is another address in the same place.
    const { state } = page;
    if (state.isFromWall) wall.opened = state.tile;
    else if (isFromWall)
      void goto(page.url.href, {
        shallow: true,
        replace: true,
        state: { isFromWall, ...(wall.opened && { tile: wall.opened }) },
      });
    if (!from?.startsWith("/play/")) return;
    if (isFromTop) isToTop = true;
    else target = come.from?.params?.["id"];
  });
  $effect(() => {
    if (isToTop && top?.focusPlay()) isToTop = false;
  });

  let refusal = $state("");
  const set = async (isWatched: boolean) => (refusal = await mark(id, isWatched));

  let isMissing = $derived(series.problem?.code === "not_found");
</script>

<Frame title={shown?.name ?? (isMissing ? m.series_missing() : m.films_series())} isFull>
  {#snippet bar()}
    <TopBar>
      <a class="quiet" href="/?kind=series" onclick={(event) => page.state.isFromWall && goBack(event)}>
        {m.series_back()}
      </a>
    </TopBar>
  {/snippet}
  {#if shown}
    <Page
      name={shown.name}
      {facts}
      poster={shown.poster}
      backdrop={series.data?.backdrop}
      description={series.data?.description}
      play={next && !why
        ? {
            address: `/play/${next.episode.id}`,
            label: next.has_started ? m.series_carry_on({ episode: nextName! }) : m.film_play(),
          }
        : undefined}
      {why}
      {refusal}
      onplay={() => (isFromTop = true)}
      bind:this={top}
    >
      {#snippet menu()}
        {#if !isWatched}
          <button type="button" onclick={() => set(true)}>{m.series_mark_watched()}</button>
        {/if}
        {#if watched || next?.has_started}
          <button type="button" onclick={() => set(false)}>{m.series_mark_not_watched()}</button>
        {/if}
      {/snippet}
    </Page>
    {#if open}
      <div class="seasons">
        {#if seasons.length > 1}
          <Tabs
            label={m.series_seasons()}
            tabs={seasons.map((season) => ({
              name: seasonOf(season.season),
              address: `?season=${encodeURIComponent(season.id)}`,
              isOpen: season === open,
            }))}
          />
        {/if}
        {#key open.id}
          <Season
            season={open}
            hasTab={seasons.length > 1}
            about={series.data?.description}
            bind:target
            onmissing={() => (isToTop = true)}
            onplay={() => (isFromTop = false)}
          />
        {/key}
      </div>
    {/if}
  {:else if series.problem}
    <div class="problem">
      <h1>{isMissing ? m.series_missing() : m.series_problem()}</h1>
      {#if isMissing}
        <p>{m.series_missing_text()}</p>
      {:else}
        <TryAgain message={series.problem.message} again={() => series.load()} />
      {/if}
    </div>
  {/if}
</Frame>

<style>
  .seasons {
    max-width: 72rem;
    margin: var(--rf-space-l) auto 0;
  }

  .problem {
    display: grid;
    gap: var(--rf-space-l);
    max-width: var(--rf-form-width);
    margin: var(--rf-space-xl) auto;
  }
</style>
