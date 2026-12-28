<!-- What comes between two episodes: the seconds until the next one starts, or why it waits. In front of everything, also of
a film that the browser's own button made as large as the screen. -->
<script lang="ts" module>
  export type Coming =
    | { is: "counting"; left: number }
    /** Whether someone is still there. */
    | { is: "asking" }
    | { is: "starting" }
    | { is: "failed"; message: string }
    /** It is loaded, but the browser wants a press. */
    | { is: "blocked" };
</script>

<script lang="ts">
  import type { TitleInList } from "@rustfin/toolkit";
  import type { Snippet } from "svelte";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import { nameOf, placeIn } from "./words.ts";

  type Props = {
    coming: Coming | undefined;
    episode: Pick<TitleInList, "name" | "in_series"> | null | undefined;
    onnow: () => void;
    onstay: () => void;
    /** The way back from the player. */
    back: Snippet;
  };
  let { coming, episode, onnow, onstay, back }: Props = $props();

  let title = $derived(
    { asking: m.next_there(), failed: m.next_failed() }[coming?.is as string] ?? m.next_title(),
  );
  let place = $derived(episode?.in_series && placeIn(episode.in_series));
  let button = $derived(
    { asking: m.next_go_on(), failed: m.try_again() }[coming?.is as string] ?? m.next_now(),
  );
</script>

<Dialog isOpen={!!coming} {title} onclose={onstay}>
  {#if episode}
    <p class="episode">{[place, episode.name || (!place && nameOf(episode))].filter(Boolean).join(" · ")}</p>
  {/if}
  {#if coming?.is === "counting"}
    <!-- Not read out every second. -->
    <p role="timer">{m.next_left({ seconds: coming.left })}</p>
  {:else if coming?.is === "failed"}
    <p class="error" role="alert">{coming.message}</p>
  {:else if coming}
    <p role="status">
      {{ asking: m.next_there_text(), starting: m.next_starting(), blocked: m.next_blocked() }[coming.is]}
    </p>
  {/if}
  <!-- The same button all the time, so that it keeps the focus. -->
  <div class="actions">
    <button type="button" onclick={onnow}>{button}</button>
    <button class="second" type="button" onclick={onstay}>{m.next_stay()}</button>
  </div>
  {@render back()}
</Dialog>

<style>
  .episode {
    font-weight: 600;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--rf-space-s) var(--rf-space-m);
    margin-block: var(--rf-space-l) var(--rf-space-s);
  }

  button {
    flex: 1;
    white-space: nowrap;
  }
</style>
