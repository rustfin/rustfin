<!-- The warning that a container would lose everything, for before anyone sets up or restores. -->
<script lang="ts">
  import { m } from "#messages";
  import type { Setup } from "./status.svelte.ts";

  let { setup }: { setup: Setup } = $props();
</script>

{#if setup.data?.data_will_be_lost}
  <div>
    <h2>{m.set_up_lost_title()}</h2>
    <p>{m.set_up_lost_text()}</p>
  </div>
{/if}

<style>
  div {
    padding: var(--rf-space-m);
    margin-bottom: var(--rf-space-l);
    background: var(--rf-raised);
    border: 1px solid var(--rf-accent);
    border-radius: var(--rf-radius);
  }

  h2 {
    margin-bottom: var(--rf-space-xs);
    color: var(--rf-accent);
  }
</style>
