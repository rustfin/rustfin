<!-- One film: its pictures, what it is about, and Play or Carry on, or why it can't be played. -->
<script lang="ts">
  import { background } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { afterNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { goBack } from "../films/back.ts";
  import { started } from "../films/started.svelte.ts";
  import { wall } from "../films/wall.svelte.ts";
  import { lengthOf, partOf, placeAt } from "../films/words.ts";
  import Frame from "../Frame.svelte";
  import Menu from "../Menu.svelte";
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
  let facts = $derived(
    [
      shown && partOf(shown),
      shown?.year,
      film.data?.runtime_ms && lengthOf(film.data.runtime_ms),
      film.data?.age_rating != null &&
        (film.data.age_rating ? m.film_age({ age: film.data.age_rating }) : m.film_all_ages()),
      isWatched && m.film_watched(),
    ].filter(Boolean),
  );
  /** Where the focus was before the film played. */
  let play = $state<HTMLElement>();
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
    if (!isBackFromPlaying || !play) return;
    isBackFromPlaying = false;
    play.focus({ preventScroll: true });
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
    <article class={{ hasBackdrop: film.data?.backdrop }}>
      {#if film.data?.backdrop}
        <!-- Only for the mood: the name says what it is. -->
        <img class="backdrop" src="{film.data.backdrop}?width=1280" width="1280" height="720" alt="" />
      {/if}
      {#if shown.poster}
        <img
          class="poster"
          src="{shown.poster}?width=342"
          srcset="{shown.poster}?width=342 342w, {shown.poster}?width=780 780w"
          sizes="(min-width: 48rem) 16rem, 8.5rem"
          width="342"
          height="513"
          alt=""
        />
      {/if}
      <div class="words">
        <h1 class={{ isLong: shown.name.length > 28 }}>{shown.name}</h1>
        {#if facts.length}
          <ul class="facts">
            {#each facts as fact (fact)}<li>{fact}</li>{/each}
          </ul>
        {/if}
        {#if shown.can_play === "yes"}
          <div class="actions">
            <a class="button play" href="/play/{id}" bind:this={play}>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4.5v15l12-7.5z" /></svg>
              {place ? m.film_carry_on({ time: placeAt(place) }) : m.film_play()}
            </a>
            <!-- Together, or the menu could be alone on a line. -->
            <div class="rest">
              {#if place}
                <a class="button second" href="/play/{id}?from=start">{m.film_from_start()}</a>
              {/if}
              {@render more(shown.name)}
            </div>
          </div>
        {:else}
          <p class="why">{WHY[shown.can_play]()}</p>
          <div class="actions">{@render more(shown.name)}</div>
        {/if}
        <p class="error" role="alert">{refusal}</p>
        {#if film.data?.description}<p class="description">{film.data.description}</p>{/if}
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
      </div>
    </article>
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

{#snippet more(name: string)}
  <Menu label={m.film_more({ name })}>
    {#if !isWatched}
      <button type="button" onclick={() => mark(true)}>{m.film_mark_watched()}</button>
    {/if}
    {#if isWatched || place}
      <button type="button" onclick={() => mark(false)}>{m.film_mark_not_watched()}</button>
    {/if}
  </Menu>
{/snippet}

<style>
  article {
    --poster: 8.5rem;

    position: relative;
    display: grid;
    gap: var(--rf-space-l);
    max-width: 72rem;
    padding-top: var(--rf-space-l);
    margin-inline: auto;
  }

  .hasBackdrop {
    /* Below most of the picture. What is over the rest of it stands where it has faded away. In a low window, or
       with large text, the picture is lower too, so that the name is in sight. */
    padding-top: min(46vw, 24rem, 35vh);
  }

  .backdrop {
    position: absolute;
    top: 0;
    left: 50%;
    z-index: -1;
    width: 100vw;
    height: min(56.25vw, 34rem, 43vh);
    object-fit: cover;
    object-position: 50% 25%;
    translate: -50%;
    /* It fades into the page, whatever color a theme gives that, and words are only where little of it is left. */
    mask-image: linear-gradient(to top, transparent, currentColor 65%);
  }

  .poster {
    width: var(--poster);
    height: auto;
    aspect-ratio: 2 / 3;
    object-fit: cover;
    background: var(--rf-raised);
    border-radius: var(--rf-radius);
  }

  /* On a phone the wide picture is enough. */
  .hasBackdrop .poster {
    display: none;
  }

  .words {
    display: grid;
    gap: var(--rf-space-m);
    justify-items: start;
    align-content: start;
    min-width: 0;
  }

  h1.isLong {
    font-size: 2.25rem;
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-m);
    color: var(--rf-quiet);
  }

  /* Quiet words would be too faint over a bright picture. */
  .hasBackdrop .facts {
    color: inherit;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--rf-space-s) var(--rf-space-m);
    align-items: center;
    width: 100%;
    margin-block: var(--rf-space-s);
  }

  .play {
    flex: 1;
    gap: var(--rf-space-s);
  }

  .rest {
    display: flex;
    gap: var(--rf-space-m);
    align-items: center;
  }

  .play:has(+ .rest .second) {
    flex-basis: 100%;
  }

  .rest:has(.second),
  .second {
    flex: 1;
  }

  /* It has to be there to be read out, but not the gap around it. */
  .error:empty {
    position: absolute;
  }

  svg {
    width: 1.5rem;
    height: 1.5rem;
    fill: currentColor;
  }

  .why {
    padding: var(--rf-space-m);
    background: var(--rf-raised);
    border: 1px solid var(--rf-line);
    border-radius: var(--rf-radius);
  }

  .description {
    max-width: 65ch;
    text-wrap: pretty;
  }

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

  @media (min-width: 48rem) {
    article {
      /* With large text there is room left for the words. */
      --poster: min(16rem, 35vw);

      grid-template-columns: var(--poster) minmax(0, 1fr);
      gap: var(--rf-space-xl);
      padding-top: var(--rf-space-xl);
    }

    article:not(:has(.poster)) {
      grid-template-columns: minmax(0, 1fr);
    }

    .hasBackdrop {
      padding-top: min(30vw, 19rem, 35vh);
    }

    .backdrop {
      height: min(56.25vw, 34rem, 63vh);
    }

    .hasBackdrop .poster {
      display: block;
    }

    .hasBackdrop .words {
      /* The name stands lower than the poster, where the picture has faded. */
      padding-top: min(9vw, 7rem, 12vh);
    }

    .play,
    .play:has(+ .rest .second),
    .rest:has(.second),
    .second {
      flex: none;
    }

    .play {
      min-width: min(12rem, 100%);
    }
  }
</style>
