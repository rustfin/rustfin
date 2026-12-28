<!-- The open season of a series: its episodes, and marking all of it as watched. Each season is another one of these, so
no late answer about one shows in another. -->
<script lang="ts">
  import { background, type Season } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { m } from "#messages";
  import Menu from "../Menu.svelte";
  import { ask, Loaded, session } from "../session.svelte.ts";
  import TryAgain from "../TryAgain.svelte";
  import Description from "./Description.svelte";
  import Episode from "./Episode.svelte";
  import { mark } from "./watched.ts";
  import { seasonOf } from "./words.ts";

  type Props = {
    season: Season;
    /** Its number is in sight already, so only a name of its own is worth a heading. */
    hasTab: boolean;
    /** What is said about the series. TMDB often says the same about its first season. */
    about: string | null | undefined;
    /** The ID of the episode that has to be in sight, with the focus. None again once that is done. */
    target: string | undefined;
    /** It isn't in this season. */
    onmissing: () => void;
    onplay: () => void;
  };
  let { season, hasTab, about, target = $bindable(), onmissing, onplay }: Props = $props();

  const { id } = untrack(() => season);
  const episodes = new Loaded(
    (options) => ask((client) => client.listEpisodes(id, options)),
    "titles_changed",
  );
  const before = session.progressVersion;
  $effect(() => {
    if (session.progressVersion !== before) untrack(() => void episodes.load(background));
  });

  let label = $derived(seasonOf(season.season));
  let name = $derived(
    !season.name || season.name.toLowerCase() === label.toLowerCase()
      ? label
      : hasTab
        ? season.name
        : m.series_named({ season: label, name: season.name }),
  );
  let hasBegun = $derived(
    episodes.data?.some(({ progress }) => progress?.is_watched || progress?.position_ms),
  );
  let refusal = $state("");
  const set = async (isWatched: boolean) => (refusal = await mark(id, isWatched));

  let list = $state<HTMLElement>();
  $effect(() => {
    if (target === undefined || !episodes.data) return;
    const row = list?.querySelector<HTMLElement>(`[data-episode="${CSS.escape(target)}"]`);
    target = undefined;
    if (!row) return onmissing();
    row.focus({ preventScroll: true });
    row.scrollIntoView({ block: "center" });
  });
</script>

<section aria-labelledby="season-{id}">
  <div class="top">
    <div>
      <h2 class={{ unseen: hasTab && name === label }} id="season-{id}">{name}</h2>
      <p class="hint">
        {season.watched
          ? m.series_seen({ watched: season.watched, count: season.episodes })
          : m.library_episodes({ count: season.episodes })}
      </p>
    </div>
    <Menu label={m.film_more({ name })}>
      {#if season.watched < season.episodes}
        <button type="button" onclick={() => set(true)}>{m.season_mark_watched()}</button>
      {/if}
      {#if hasBegun}
        <button type="button" onclick={() => set(false)}>{m.season_mark_not_watched()}</button>
      {/if}
    </Menu>
  </div>
  <p class="error" role="alert">{refusal}</p>
  {#if season.description && season.description !== about}<Description text={season.description} />{/if}
  {#if episodes.data?.length}
    <!-- Safari takes a list without marks for no list. -->
    <!-- svelte-ignore a11y_no_redundant_roles -->
    <ul role="list" bind:this={list}>
      {#each episodes.data as episode (episode.title.id)}<Episode {episode} {onplay} />{/each}
    </ul>
  {:else if episodes.data}
    <p>{m.series_empty()}</p>
  {:else if episodes.problem}
    <TryAgain message={episodes.problem.message} again={() => episodes.load()} />
  {:else}
    <ul aria-hidden="true">
      {#each { length: Math.min(season.episodes, 8) } as _, i (i)}<li class="still"></li>{/each}
    </ul>
  {/if}
</section>

<style>
  section {
    gap: var(--rf-space-s);
    margin-top: var(--rf-space-s);
  }

  .top {
    display: flex;
    gap: var(--rf-space-m);
    align-items: center;
    justify-content: space-between;
  }

  .error:empty {
    position: absolute;
  }

  .still {
    padding-block: var(--rf-space-m);
    border-bottom: 1px solid var(--rf-line);
  }

  .still::before {
    display: block;
    width: 7.5rem;
    aspect-ratio: 16 / 9;
    content: "";
    background: var(--rf-raised);
    border-radius: var(--rf-radius);
  }

  @media (min-width: 48rem) {
    .still::before {
      width: 13rem;
    }
  }
</style>
