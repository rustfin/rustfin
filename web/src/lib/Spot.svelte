<!-- The panels registered for one spot, or nothing. -->
<script lang="ts">
  import { panelsIn, type SpotName } from "./spots.ts";

  let { name }: { name: SpotName } = $props();
</script>

{#each panelsIn(name) as element (element)}
  <svelte:element this={element} />
{/each}
