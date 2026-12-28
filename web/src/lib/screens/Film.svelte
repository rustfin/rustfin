<!-- One film: its pictures, what it is about, and Play or Carry on, or why it can't be played. -->
<script lang="ts">
  import { background } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { afterNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { goBack } from "../films/back.ts";
  import Page from "../films/Page.svelte";
  import { started } from "../films/started.svelte.ts";
  import { wall } from "../films/wall.svelte.ts";
  import { ageOf, lengthOf, partOf, placeAt } from "../films/words.ts";
  import Frame from "../Frame.svelte";
  import { refusalOf } from "../problem.ts";
  import { ask, Loaded, session } from "../session.svelte.ts";
  import TopBar from "../TopBar.svelte";
  import TryAgain from "../TryAgain.svelte";

  const id = page.params.id!;
  const film = new Loaded(
    (options) => ask((client) => client.getTitle(id, options)),
    "titles_changed",
  );
  /** What the wall knows is there at once. */
  let shown = $derived(film.data ?? (film.problem ? undefined : wall.find(id)));
  /** Where someone who comes back is. */
  let place = $derived(
    (film.data ? film.data.progress : started.find(id))?.position_ms ?? 0,
  );
  let isWatched = $derived(!!film.data?.progress?.is_watched);
  let isAdmin = $derived(session.me?.account?.role === "admin");
  let facts = $derived([
    shown && partOf(shown),
    shown?.year,
    film.data?.runtime_ms && lengthOf(film.data.runtime_ms),
    ageOf(film.data),
    isWatched && m.film_watched(),
  ]);
  let top = $state<Page>();
  let isBackFromPlaying = $state(false);
  afterNavigate((come) => {
    const from = come.from?.url.pathname;
    const isOpened = from === "/" && come.type === "link";
    // Kept with this place in the history: the menu leads to the wall too, and from there the way back leads here.
    if (isOpened)
      void goto(page.url.href, { shallow: true, replace: true, state: { isFromWall: true } });
    if (isOpened || page.state.isFromWall) wall.opened = `/film/${id}`;
    isBackFromPlaying = from === `/play/${id}`;
  });
  $effect(() => {
    if (isBackFromPlaying && top?.focusPlay()) isBackFromPlaying = false;
  });
  // The player's last place can come after the answer that is shown here.
  const before = session.progressVersion;
  $effect(() => {
    if (session.progressVersion !== before) untrack(() => void film.load(background));
  });

  let refusal = $state("");

  async function mark(is_watched: boolean) {
    refusal = "";
    const problem = await refusalOf(() => ask((client) => client.setWatched(id, { is_watched })));
    refusal = problem?.message ?? "";
    await Promise.all([film.load(), started.load()]);
  }

  let isMissing = $derived(film.problem?.code === "not_found");

  const WHY = {
    needs_ffmpeg: () => (isAdmin ? m.film_needs_ffmpeg_admin() : m.film_needs_ffmpeg_text()),
    offline: () => (isAdmin ? m.film_offline_admin() : m.film_offline_text()),
    broken: () => m.film_broken_text(),
  };
</script>

<Frame title={shown?.name ?? (isMissing ? m.film_missing() : m.films_title())} isFull>
  {#snippet bar()}
    <TopBar>
      <a class="quiet" href="/" onclick={(event) => page.state.isFromWall && goBack(event)}>
        {m.film_back()}
      </a>
    </TopBar>
  {/snippet}
  {#if shown}
    <Page
      name={shown.name}
      {facts}
      poster={shown.poster}
      backdrop={film.data?.backdrop}
      description={film.data?.description}
      play={shown.can_play === "yes"
        ? {
            address: `/play/${id}`,
            label: place ? m.film_carry_on({ time: placeAt(place) }) : m.film_play(),
          }
        : undefined}
      fromStart={place ? { address: `/play/${id}?from=start`, label: m.film_from_start() } : undefined}
      why={shown.can_play === "yes" ? undefined : WHY[shown.can_play]()}
      {refusal}
      bind:this={top}
    >
      {#snippet menu()}
        {#if !isWatched}
          <button type="button" onclick={() => mark(true)}>{m.film_mark_watched()}</button>
        {/if}
        {#if isWatched || place}
          <button type="button" onclick={() => mark(false)}>{m.film_mark_not_watched()}</button>
        {/if}
      {/snippet}
      {#if film.data?.file_names?.length}
        <section>
          <h2>{m.film_files()}</h2>
          <ul>
            {#each film.data.file_names as name, i (i)}<li class="file">{name}</li>{/each}
          </ul>
          {#if film.data.match !== "matched"}
            <p class="hint">
              {film.data.match === "unsure" ? m.film_unsure() : m.film_unmatched()}
            </p>
          {/if}
        </section>
      {/if}
    </Page>
  {:else if film.problem}
    <div class="problem">
      <h1>{isMissing ? m.film_missing() : m.film_problem()}</h1>
      {#if isMissing}
        <p>{m.film_missing_text()}</p>
      {:else}
        <TryAgain message={film.problem.message} again={() => film.load()} />
      {/if}
    </div>
  {/if}
</Frame>

<style>
  section {
    gap: var(--rf-space-s);
    margin-top: var(--rf-space-l);
  }

  h2 {
    font-size: var(--rf-size-text);
  }

  .file {
    font-size: var(--rf-size-small);
    color: var(--rf-quiet);
    overflow-wrap: anywhere;
  }

  .problem {
    display: grid;
    gap: var(--rf-space-l);
    max-width: var(--rf-form-width);
    margin: var(--rf-space-xl) auto;
  }
</style>
