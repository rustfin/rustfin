<!-- The frame of a page outside the library: the name at the top, one column below it. -->
<script lang="ts">
  import { type Snippet, untrack } from "svelte";
  import { m } from "#messages";
  import { session } from "./session.svelte.ts";

  type Props = {
    title: string;
    /** What the page shows now, when the title alone doesn't tell. */
    step?: string;
    isWide?: boolean;
    /** For a page that grows with what is chosen on it: in the middle, the choices would move away. */
    isTop?: boolean;
    children: Snippet;
  };
  let { title, step = title, isWide = false, isTop = false, children }: Props = $props();

  let heading: HTMLElement;
  let before = untrack(() => step);

  // The next step of a page: what had the focus is gone, and nobody who can't see it would know.
  $effect(() => {
    if (step !== before) heading.focus();
    before = step;
  });
</script>

<svelte:head><title>{title} - {m.app_name()}</title></svelte:head>

<div class={{ frame: true, isLost: session.isLost }}>
  <header>{m.app_name()}</header>
  <p class="lost" role="status">{session.isLost ? m.server_lost() : ""}</p>
  <main class={{ isWide, isTop }}>
    <h1 bind:this={heading} tabindex="-1">{title}</h1>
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

  /* In sight wherever the page is scrolled to, and nothing moves when it comes and goes. */
  .lost:not(:empty) {
    position: fixed;
    inset: auto var(--rf-edge-x) var(--rf-edge-y);
    z-index: 1;
    width: fit-content;
    padding: var(--rf-space-s) var(--rf-space-m);
    margin-inline: auto;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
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
    main:not(.isWide, .isTop) {
      margin-block: auto;
    }
  }
</style>
