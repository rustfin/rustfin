<!-- Why a page can't go on, and a button that asks the server again. -->
<script lang="ts">
  import { m } from "#messages";
  import { time } from "./words.ts";
  import Words from "./Words.svelte";

  let { message, again }: { message: string; again: () => Promise<void> } = $props();

  let checkedAt = $state("");
  let isBusy = $state(false);

  /** When nothing has changed, the page would look as if the button did nothing. */
  async function lookAgain() {
    if (isBusy) return;
    isBusy = true;
    try {
      await again();
    } finally {
      isBusy = false;
    }
    checkedAt = time(Date.now());
  }
</script>

<p role="alert"><Words text={message} /></p>
<button type="button" onclick={lookAgain}>{isBusy ? m.checking() : m.try_again()}</button>
<p class="hint" role="status">{checkedAt && m.checked_at({ time: checkedAt })}</p>

<style>
  button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }

  .hint {
    margin-top: var(--rf-space-s);
  }
</style>
