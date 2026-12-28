<!-- What an episode or a season is about: three lines of it, and a button for the rest when there is more. A season can
have fifty of these. -->
<script lang="ts">
  import { m } from "#messages";

  let { text }: { text: string } = $props();

  let words = $state<HTMLElement>();
  let isCut = $state(false);
  let isOpen = $state(false);

  $effect(() => {
    void text;
    if (!words || isOpen) return;
    // How much fits changes with the window and the size of the text.
    const watching = new ResizeObserver(() => {
      isCut = words!.scrollHeight > words!.clientHeight + 1;
    });
    watching.observe(words);
    return () => watching.disconnect();
  });
</script>

<div>
  <p class={{ isOpen }} bind:this={words}>{text}</p>
  {#if isCut}
    <button class="quiet" type="button" aria-expanded={isOpen} onclick={() => (isOpen = !isOpen)}>
      {isOpen ? m.description_less() : m.description_more()}
    </button>
  {/if}
</div>

<style>
  div {
    max-width: 65ch;
  }

  p:not(.isOpen) {
    display: -webkit-box;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
  }

  /* An episode plays with a press anywhere in its line, but for this. */
  button {
    position: relative;
    z-index: 1;
    font-size: var(--rf-size-small);
  }
</style>
