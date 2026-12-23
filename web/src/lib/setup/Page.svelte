<!-- Around a page of setup: says why there is nothing to do here, or shows what is inside. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import Moving from "../Moving.svelte";
  import TryAgain from "../TryAgain.svelte";
  import BeingRestored from "./BeingRestored.svelte";
  import type { Setup } from "./status.svelte.ts";

  type Props = {
    setup: Setup;
    title: string;
    /** What was typed so far. */
    code: string;
    /** The restore is this page's own, so what is inside says how it goes. */
    isOurs?: boolean;
    isTop?: boolean;
    children: Snippet;
  };
  let { setup, title, code, isOurs = false, isTop = false, children }: Props = $props();

  let refusal = $derived(setup.data?.message ?? setup.problem?.message);
  let stand = $derived.by(() => {
    if (isOurs) return "open";
    if (setup.data && !setup.data.open) return "done";
    if (refusal) return "refused";
    if (setup.data) return setup.data.restoring ? "held" : "open";
    return undefined;
  });
  let shownTitle = $derived.by(() => {
    if (stand === "done") return m.set_up_done_title();
    return stand === "held" ? m.held_title() : title;
  });

  /** The title alone can stay the same while what is below it goes. */
  let step = $derived(stand ? `${stand}: ${shownTitle}` : "");

  /** Not at once, or it would flash in every visit. */
  let isSlow = $state(false);
  $effect(() => {
    if (stand) return;
    const timer = setTimeout(() => (isSlow = true), 1_000);
    return () => clearTimeout(timer);
  });
</script>

{#if stand || isSlow}
  <Frame title={shownTitle} {step} {isTop}>
    {#if stand === "done"}
      <p>{m.set_up_done_text()}</p>
      <a class="button" href="/sign-in">{m.sign_in_button()}</a>
    {:else if stand === "refused"}
      <TryAgain message={refusal!} again={() => setup.load()} />
    {:else if stand === "held"}
      <BeingRestored {setup} {code} />
    {:else if stand === "open"}
      {@render children()}
    {:else}
      <p role="status">{m.setup_waiting()}</p>
      <div><Moving /></div>
    {/if}
  </Frame>
{/if}

<style>
  div {
    margin-top: var(--rf-space-m);
  }

  a {
    width: 100%;
    margin-top: var(--rf-space-l);
  }
</style>
