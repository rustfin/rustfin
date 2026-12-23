<!-- A sentence with commands in it, between backticks. The server's messages are written that way too. -->
<script lang="ts">
  let { text }: { text: string } = $props();

  const isLong = (command: string | undefined) => !!command && command.length > 25;
  const parts = $derived(text.split("`"));
</script>

<!-- A long command breaks between its words only: a browser would also break it after a hyphen. It has a
     line of its own, so a full stop after it would stand alone on the next one. -->
{#each parts as part, i (i)}{#if i % 2 && isLong(part)}<code class="long">{#each part.split(" ") as word, j (j)}{j ? " " : ""}<span>{word}</span>{/each}</code>{:else if i % 2}<code>{part}</code>{:else}{isLong(parts[i - 1]) ? part.replace(/^\./, "") : part}{/if}{/each}

<style>
  span {
    white-space: nowrap;
  }
</style>
