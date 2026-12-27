<!-- A button that makes room for its form, and comes back with a word on how it went. -->
<script lang="ts">
  import { type Snippet, tick } from "svelte";

  type Props = { label: string; children: Snippet<[close: (said?: string) => Promise<void>]> };
  let { label, children }: Props = $props();

  let isOpen = $state(false);
  let said = $state("");
  let place: HTMLElement;

  async function show(isNowOpen: boolean, words = "") {
    isOpen = isNowOpen;
    said = words;
    await tick();
    place.querySelector<HTMLElement>("input:not([hidden]), button")!.focus();
  }
</script>

<div bind:this={place}>
  {#if isOpen}
    {@render children((words) => show(false, words))}
  {:else}
    <button class="second" type="button" onclick={() => show(true)}>{label}</button>
  {/if}
  <p role="status">{said}</p>
</div>

<style>
  div {
    max-width: var(--rf-form-width);
  }

  p:not(:empty) {
    margin-top: var(--rf-space-s);
  }
</style>
