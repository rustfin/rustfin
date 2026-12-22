<!-- The frame of a page outside the library: the name at the top, one narrow column below it. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { m } from "#messages";

  let { title, children }: { title: string; children: Snippet } = $props();
</script>

<svelte:head><title>{title} - {m.app_name()}</title></svelte:head>

<div class="frame">
  <header>{m.app_name()}</header>
  <main>
    <h1>{title}</h1>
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

  h1 {
    margin-bottom: var(--rf-space-l);
  }

  /* With room to spare the column sits in the middle. On a phone it stays up, clear of the keyboard. */
  @media (min-width: 40rem) {
    main {
      margin-block: auto;
    }
  }
</style>
