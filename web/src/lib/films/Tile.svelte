<!-- One film on the wall: its poster, or its name on a plain tile, and a word about it below. -->
<script lang="ts">
  import type { TitleInList } from "@rustfin/toolkit";
  import { m } from "#messages";
  import { partOf, STATES } from "./words.ts";

  type Props = {
    title: TitleInList;
    /** Its place in the list, because the page only has the films around what is in sight. */
    place: number;
    /** How many there are. -1: nobody knows yet. */
    count: number;
    /** In sight at the start: don't wait to load its poster. */
    isFirst: boolean;
    onopen: () => void;
  };
  let { title, place, count, isFirst, onopen }: Props = $props();

  /** The address that didn't work. Another picture has another one. */
  let broken = $state<string>();
  let poster = $derived(title.poster === broken ? undefined : title.poster);
  let away = $derived(STATES[title.can_play]?.());
  let about = $derived([partOf(title), away ?? title.year].filter(Boolean).join(" · "));
</script>

<li aria-posinset={place} aria-setsize={count}>
  <a href="/film/{title.id}" class={{ isAway: away }} onclick={onopen}>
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
      <span class="plain" aria-hidden="true"><span>{title.name}</span></span>
    {/if}
    <span class="words">
      <span class="name">{title.name}</span>
      <span class="about">{about}</span>
    </span>
  </a>
</li>

<style>
  a {
    display: block;
    text-decoration: none;
    border-radius: var(--rf-radius);
    /* Not below the bar, and with the words under it, when the keyboard or a remote goes there. */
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
