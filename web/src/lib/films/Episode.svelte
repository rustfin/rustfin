<!-- One episode in the list of its season. A press plays it, unless it can't be played right now. -->
<script lang="ts">
  import type { EpisodeInSeason } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Menu from "../Menu.svelte";
  import Description from "./Description.svelte";
  import { mark } from "./watched.ts";
  import { lengthOf, nameOf, numberOf, STATES } from "./words.ts";

  type Props = {
    episode: EpisodeInSeason;
    onplay: () => void;
  };
  let { episode, onplay }: Props = $props();

  /** The address of a picture that didn't work. */
  let broken = $state<string>();
  let refusal = $state("");
  let title = $derived(episode.title);
  let still = $derived(title.still === broken ? undefined : title.still);
  let number = $derived(title.in_series && numberOf(title.in_series));
  let name = $derived(
    title.name && number != null
      ? m.series_numbered({ number, name: title.name })
      : nameOf(title),
  );
  let away = $derived(STATES[title.can_play]?.());
  let length = $derived(episode.duration_ms);
  let place = $derived(episode.progress?.position_ms ?? 0);
  let isWatched = $derived(!!episode.progress?.is_watched);
  let facts = $derived(
    [
      away,
      length && lengthOf(length),
      place && length ? m.film_left({ time: lengthOf(length - place) }) : isWatched && m.film_watched(),
    ].filter(Boolean),
  );
</script>

<li class={{ isAway: away }}>
  <span class="picture">
    {#if still}
      <img
        src="{still}?width=300"
        width="300"
        height="169"
        alt=""
        loading="lazy"
        decoding="async"
        onerror={() => (broken = title.still ?? undefined)}
      />
    {:else}
      <span class="plain" aria-hidden="true">{number}</span>
    {/if}
    {#if place && length}
      <!-- The words beside it say it too. -->
      <span class="bar" aria-hidden="true">
        <span style:width="{(100 * place) / length}%"></span>
      </span>
    {/if}
  </span>
  <!-- One that can't be played still gets the focus when a search leads to it. -->
  <svelte:element
    this={away ? "div" : "a"}
    class="episode"
    data-episode={title.id}
    href={away ? undefined : `/play/${title.id}`}
    role={away ? "group" : undefined}
    tabindex={away ? -1 : undefined}
    onclick={() => !away && onplay()}
  >
    <span class="name">{name}</span>
    <span class="about">{facts.join(" · ")}</span>
  </svelte:element>
  {#if episode.description}<div class="text"><Description text={episode.description} /></div>{/if}
  <div class="menu">
    <Menu label={m.film_more({ name })}>
      {#if !isWatched}
        <button type="button" onclick={async () => (refusal = await mark(title.id, true))}>
          {m.film_mark_watched()}
        </button>
      {/if}
      {#if isWatched || place}
        <button type="button" onclick={async () => (refusal = await mark(title.id, false))}>
          {m.film_mark_not_watched()}
        </button>
      {/if}
    </Menu>
  </div>
  <p class="error" role="alert">{refusal}</p>
</li>

<style>
  li {
    position: relative;
    display: grid;
    grid-template:
      "picture words menu" auto
      "text text text" auto
      "error error error" auto / 7.5rem minmax(0, 1fr) auto;
    column-gap: var(--rf-space-m);
    align-items: start;
    padding-block: var(--rf-space-m);
    border-bottom: 1px solid var(--rf-line);
  }

  .episode {
    grid-area: words;
    min-height: var(--rf-target);
    text-decoration: none;
    outline: none;
    /* Not at the edge of the window when the arrow keys go there. */
    scroll-margin-block: 6rem;
  }

  /* A press anywhere in the line plays it, but a screen reader doesn't read all of that as the name of the link. */
  .episode::after {
    position: absolute;
    /* Room between the picture and the frame. */
    inset: 0 calc(-1 * var(--rf-space-s));
    content: "";
    border-radius: var(--rf-radius);
  }

  .episode:focus-visible::after,
  :global(:root[data-layout="tv"]) .episode:focus::after {
    outline: var(--rf-focus-width) solid var(--rf-accent);
  }

  :global(:root[data-layout="tv"]) .episode:focus {
    outline: none;
  }

  div.episode::after {
    pointer-events: none;
  }

  .menu {
    position: relative;
    z-index: 1;
    grid-area: menu;
  }

  .picture {
    position: relative;
    grid-area: picture;
  }

  img,
  .plain {
    display: block;
    width: 100%;
    height: auto;
    aspect-ratio: 16 / 9;
    object-fit: cover;
    background: var(--rf-raised);
    border-radius: var(--rf-radius);
  }

  .plain {
    display: grid;
    place-items: center;
    font-family: var(--rf-font-title);
    font-size: 2.25rem;
    font-weight: 900;
    line-height: 1;
    color: var(--rf-quiet);
    box-shadow: inset 0 0 0 1px var(--rf-line);
  }

  .bar {
    position: absolute;
    inset: auto var(--rf-space-s) var(--rf-space-s);
    height: 0.375rem;
    overflow: hidden;
    /* Also on a bright picture. */
    background: var(--rf-bg);
    border: 1px solid var(--rf-bg);
    border-radius: var(--rf-radius-button);
  }

  .bar span {
    display: block;
    height: 100%;
    background: var(--rf-accent);
  }

  .name {
    display: block;
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .about {
    display: block;
    font-size: var(--rf-size-small);
    color: var(--rf-quiet);
  }

  .text {
    grid-area: text;
    margin-top: var(--rf-space-s);
    font-size: var(--rf-size-small);
    color: var(--rf-quiet);
  }

  .isAway img {
    opacity: 0.4;
  }

  .error {
    grid-area: error;
  }

  li:has(a:active) :is(img, .plain) {
    filter: brightness(0.7);
  }

  @media (hover: hover) {
    li:has(a:hover:not(:active)) :is(img, .plain) {
      filter: brightness(1.15);
    }
  }

  @media (min-width: 48rem) {
    li {
      grid-template:
        "picture words menu" auto
        "picture text menu" 1fr
        "error error error" auto / 13rem minmax(0, 1fr) auto;
      column-gap: var(--rf-space-l);
    }
  }
</style>
