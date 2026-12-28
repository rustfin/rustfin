<!-- The top of the page of a film or a series: its pictures, what it is about, and Play or why it can't be played. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { m } from "#messages";
  import Menu from "../Menu.svelte";

  type Play = { label: string; address: string };
  type Props = {
    name: string;
    /** Only those that there are. */
    facts: (string | number | false | null | undefined)[];
    poster?: string | null | undefined;
    backdrop?: string | null | undefined;
    description?: string | null | undefined;
    play?: Play | undefined;
    /** Beside it. */
    fromStart?: Play | undefined;
    /** Why it can't be played. */
    why?: string | undefined;
    /** What went wrong with something from the menu. */
    refusal: string;
    /** The rows of the menu. */
    menu: Snippet;
    children?: Snippet;
    onplay?: () => void;
  };
  let {
    name,
    facts,
    poster,
    backdrop,
    description,
    play,
    fromStart,
    why,
    refusal,
    menu,
    children,
    onplay,
  }: Props = $props();

  let known = $derived(facts.filter((fact) => !!fact));
  let button = $state<HTMLElement>();
  /** Someone who comes back from playing it. False: there is no such button. */
  export function focusPlay() {
    button?.focus({ preventScroll: true });
    return !!button;
  }
</script>

<article class={{ hasBackdrop: backdrop }}>
  {#if backdrop}
    <!-- Only for the mood: the name says what it is. -->
    <img class="backdrop" src="{backdrop}?width=1280" width="1280" height="720" alt="" />
  {/if}
  {#if poster}
    <img
      class="poster"
      src="{poster}?width=342"
      srcset="{poster}?width=342 342w, {poster}?width=780 780w"
      sizes="(min-width: 48rem) 16rem, 8.5rem"
      width="342"
      height="513"
      alt=""
    />
  {/if}
  <div class="words">
    <h1 class={{ isLong: name.length > 28 }}>{name}</h1>
    {#if known.length}
      <ul class="facts">
        {#each known as fact (fact)}<li>{fact}</li>{/each}
      </ul>
    {/if}
    {#if play}
      <div class="actions">
        <a class="button play" href={play.address} bind:this={button} onclick={onplay}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4.5v15l12-7.5z" /></svg>
          {play.label}
        </a>
        <!-- Together, or the menu could be alone on a line. -->
        <div class="rest">
          {#if fromStart}
            <a class="button second" href={fromStart.address}>{fromStart.label}</a>
          {/if}
          {@render more()}
        </div>
      </div>
    {:else}
      {#if why}<p class="why">{why}</p>{/if}
      <div class="actions">{@render more()}</div>
    {/if}
    <p class="error" role="alert">{refusal}</p>
    {#if description}<p class="description">{description}</p>{/if}
    {@render children?.()}
  </div>
</article>

{#snippet more()}
  <Menu label={m.film_more({ name })}>{@render menu()}</Menu>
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
