<!-- A film, series or episode on the wall, or in the row above it: its poster, or its name on a plain tile, and a word about it below. -->
<script lang="ts">
  import type { StartedTitle, TitleInList } from "@rustfin/toolkit";
  import { m } from "#messages";
  import { lengthOf, nameOf, partOf, placeIn, STATES, yearsOf } from "./words.ts";

  type Props = {
    title: TitleInList;
    /** Its place in the list, when the page only has the films around what is in sight. */
    place?: number;
    /** How many there are then. -1: nobody knows yet. */
    count?: number;
    /** They started it: a press plays on, and the tile shows how far they are. */
    progress?: StartedTitle;
    /** In sight at the start: don't wait to load its poster. */
    isFirst: boolean;
    /** Gets the address it leads to. */
    onopen: (address: string) => void;
  };
  let { title, place, count, progress, isFirst, onopen }: Props = $props();

  /** The address that didn't work. Another picture has another one. */
  let broken = $state<string>();
  let poster = $derived(title.poster === broken ? undefined : title.poster);
  let away = $derived(STATES[title.can_play]?.());
  let series = $derived(title.in_series);
  /** In the row it stands for its series. */
  let isSeries = $derived(progress && series);
  let name = $derived(isSeries ? series!.series_name : nameOf(title));
  /** None for an episode that they haven't begun: it comes after the last one they saw. */
  let length = $derived(progress?.position_ms ? progress.duration_ms : undefined);
  let left = $derived(
    progress && length && m.film_left({ time: lengthOf(length - progress.position_ms) }),
  );
  let about = $derived(away ?? (left || yearsOf(title)));
  /** The page of the film or the series says why one can't be played. */
  let address = $derived.by(() => {
    if (progress && !away) return `/play/${title.id}`;
    if (series) return `/series/${series.series_id}?episode=${title.id}`;
    return `/${title.kind}/${title.id}`;
  });
</script>

<li aria-posinset={place} aria-setsize={count}>
  <a href={address} class={{ isAway: away }} onclick={() => onopen(address)}>
    <span class="picture">
      {#if poster}
        <!-- Its name is below. -->
        <img
          src="{poster}?width=342"
          width="342"
          height="513"
          alt=""
          loading={isFirst ? "eager" : "lazy"}
          decoding="async"
          onerror={() => (broken = title.poster ?? undefined)}
        />
      {:else}
        <span class="plain" aria-hidden="true"><span>{series?.series_name ?? name}</span></span>
      {/if}
      {#if progress && length}
        <!-- The words below say it too. -->
        <span class="bar" aria-hidden="true">
          <span style:width="{(100 * progress.position_ms) / length}%"></span>
        </span>
      {/if}
    </span>
    <span class={{ words: true, isSeries }}>
      <span class="name">{name}</span>
      {#if isSeries}
        <span class="about">{placeIn(series!) ?? title.name}</span>
        <span class="about">{about}</span>
      {:else if series}
        <!-- A long name leaves room for the number. -->
        <span class="about of"><span>{series.series_name}</span><span>{placeIn(series)}</span></span>
      {:else}
        <span class="about">{[partOf(title), about].filter(Boolean).join(" · ")}</span>
      {/if}
    </span>
  </a>
</li>

<style>
  a {
    display: block;
    text-decoration: none;
    border-radius: var(--rf-radius);
  }

  /* Not below the bar, and with the words under it, when the keyboard or a remote goes there. From below the bar no
     arrow key would find the way up to it. */
  a,
  :global(:root[data-layout="tv"]) a:focus {
    scroll-margin-block: calc(var(--rf-target) + 3 * var(--rf-space-m)) var(--rf-space-l);
  }

  img,
  .plain {
    display: block;
    width: 100%;
    height: auto;
    aspect-ratio: 2 / 3;
    object-fit: cover;
    background: var(--rf-raised);
    border-radius: var(--rf-radius);
  }

  .plain {
    display: grid;
    align-content: center;
    padding: var(--rf-space-s);
    overflow: hidden;
    container-type: inline-size;
    box-shadow: inset 0 0 0 1px var(--rf-line);
  }

  .picture {
    position: relative;
    display: block;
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

  .plain span {
    display: -webkit-box;
    overflow: hidden;
    font-family: var(--rf-font-title);
    font-size: 17cqi;
    font-weight: 900;
    line-height: 1;
    color: var(--rf-quiet);
    text-align: center;
    text-transform: uppercase;
    overflow-wrap: anywhere;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 6;
    line-clamp: 6;
  }

  /* Room for two lines of the name and one more, so that every row is as high as the others. In whole pixels, or
     the way back to a place far down would miss it by a few. */
  .words {
    display: block;
    min-height: calc(4.5 * var(--rf-size-small));
    margin-top: var(--rf-space-s);
    font-size: var(--rf-size-small);
    line-height: 1.5;
  }

  .name {
    display: -webkit-box;
    overflow: hidden;
    overflow-wrap: anywhere;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  .about {
    display: block;
    overflow: hidden;
    color: var(--rf-quiet);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* It has a line more below its name. */
  .isSeries .name {
    -webkit-line-clamp: 1;
    line-clamp: 1;
  }

  .of {
    display: flex;
  }

  .of span {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .of span + span:not(:empty) {
    flex: none;

    &::before {
      white-space: pre;
      content: " · ";
    }
  }

  /* Not a plain one: its name has to stay readable. */
  .isAway img {
    opacity: 0.4;
  }

  a:active :is(img, .plain) {
    filter: brightness(0.7);
  }

  @media (hover: hover) {
    img,
    .plain {
      transition: filter 0.15s;
    }

    a:hover:not(:active) :is(img, .plain) {
      filter: brightness(1.15);
    }
  }
</style>
