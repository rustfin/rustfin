<!-- What a page of setup says while someone restores a backup, and a form that cancels it. -->
<script lang="ts">
  import { untrack } from "svelte";
  import { m } from "#messages";
  import Form from "../Form.svelte";
  import { ask } from "../session.svelte.ts";
  import Words from "../Words.svelte";
  import Code from "./Code.svelte";
  import type { Setup } from "./status.svelte.ts";

  let { setup, code: known }: { setup: Setup; code: string } = $props();

  /** Its own, so that a wrong one never takes the place of the right one behind it. */
  let code = $state(untrack(() => known));

  $effect(() => setup.watch(3_000));

  async function send() {
    await setup.use(() => ask((client) => client.cancelSetupRestore({ code })));
    await setup.load();
  }
</script>

<div>
  <p>{m.held_text()}</p>
  <p>{m.held_until()}</p>
  <p><Words text={m.held_cancel()} /></p>
</div>
<Form
  button={m.held_button()}
  busy={m.held_busy()}
  missing={m.setup_code_missing()}
  faults={{ wrong_code: "code" }}
  {send}
>
  <Code bind:value={code} />
</Form>

<style>
  div {
    display: grid;
    gap: var(--rf-space-s);
    margin-bottom: var(--rf-space-l);
  }
</style>
