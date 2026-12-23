<!-- A sentence with commands in it, between backticks. The server's messages are written that way too. -->
<script lang="ts">
  let { text }: { text: string } = $props();
</script>

<!-- A long command breaks between its words only: a browser would also break it after a hyphen. -->
{#each text.split("`") as part, i (i)}{#if i % 2 && part.length > 30}<code class="long">{#each part.split(" ") as word, j (j)}{j ? " " : ""}<span>{word}</span>{/each}</code>{:else if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}

<style>
  span {
    white-space: nowrap;
  }
</style>
