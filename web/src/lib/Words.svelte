<!-- A sentence with commands in it, between backticks. The server's messages are written that way too. -->
<script lang="ts">
  let { text }: { text: string } = $props();
</script>

{#each text.split("`") as part, i (i)}{#if i % 2}<code class={{ long: part.length > 30 }}>{part}</code>{:else}{part}{/if}{/each}
