<!-- The frame of a page: the bar or the name at the top, and one column below it, or the whole width. -->
<script lang="ts">
  import { type Snippet, untrack } from "svelte";
  import { m } from "#messages";
  import Notice from "./Notice.svelte";
  import { session } from "./session.svelte.ts";

  type Props = {
    title: string;
    /** What the page shows now, when the title alone doesn't tell. */
    step?: string;
    isWide?: boolean;
    /** For a page that grows with what is chosen on it: in the middle, the choices would move away. */
    isTop?: boolean;
    /** No column and no heading: the page brings its own. */
    isFull?: boolean;
    /** The bar of a signed-in page, in place of the name. */
    bar?: Snippet;
    children: Snippet;
  };
  let {
    title,
    step = title,
    isWide = false,
    isTop = false,
    isFull = false,
    bar,
    children,
  }: Props = $props();

  let heading = $state<HTMLElement>();
  let before = untrack(() => step);

  // The next step of a page: what had the focus is gone, and nobody who can't see it would know.
  $effect(() => {
    if (step !== before) heading?.focus();
    before = step;
  });
</script>

<svelte:head><title>{title} - {m.app_name()}</title></svelte:head>

<div class={{ frame: true, isLost: session.isLost }}>
  {#if bar}{@render bar()}{:else}<header>{m.app_name()}</header>{/if}
  <Notice text={session.isLost ? m.server_lost() : ""} />
  <main class={{ isWide, isTop, isFull }}>
    {#if !isFull}<h1 bind:this={heading} tabindex="-1">{title}</h1>{/if}
    {@render children()}
  </main>
</div>

<style>
  .frame {
    display: flex;
    flex-direction: column;
    min-height: 100vh;
    min-height: 100svh;
    padding: var(--rf-edge-y) var(--rf-edge-x);
  }

  header {
    font-family: var(--rf-font-title);
    font-size: var(--rf-size-brand);
    font-weight: 900;
    line-height: 1;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }

  main {
    width: 100%;
    max-width: var(--rf-form-width);
    margin: var(--rf-space-xl) auto;
  }

  .isWide {
    max-width: var(--rf-page-width);
  }

  .isFull {
    max-width: none;
    margin-block: 0;
  }

  /* So that the line covers nothing at the end of the page. */
  .isLost {
    padding-bottom: calc(var(--rf-edge-y) + 2 * var(--rf-target));
  }

  h1 {
    margin-bottom: var(--rf-space-l);
    /* It only gets the focus to be read out, also right after the page was opened. The TV layout shows it all the same. */
    outline: none;
  }

  /* With room to spare the column sits in the middle. On a phone it stays up, clear of the keyboard. */
  @media (min-width: 40rem) {
    main:not(.isWide, .isTop, .isFull) {
      margin-block: auto;
    }
  }
</style>
