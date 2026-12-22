<!-- The form for a new password. It names your API keys, because those go on working. -->
<script lang="ts">
  import type { Account } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ask, Loaded, reload } from "../session.svelte.ts";
  import { list } from "../words.ts";

  let { me, close }: { me: Account; close: (said?: string) => void } = $props();

  const keys = new Loaded(() => ask((client) => client.listMyApiKeys()));
  let current = $state("");
  let fresh = $state("");

  async function send() {
    await ask((client) => client.changeMyPassword({ current, new: fresh }));
    // The other devices are gone from the list below.
    reload();
    close(m.password_changed());
  }
</script>

<Form
  button={m.password_save()}
  busy={m.password_busy()}
  missing={m.password_missing()}
  faults={{ wrong_password: "current", password_too_weak: "new" }}
  {send}
  oncancel={() => close()}
>
  <Field
    name="current"
    label={m.password_current()}
    type="password"
    autocomplete="current-password"
    bind:value={current}
  />
  <Field
    name="new"
    label={m.password_new()}
    hint={me.role === "admin" ? m.password_rule_admin() : m.password_rule_regular()}
    type="password"
    autocomplete="new-password"
    bind:value={fresh}
  />
  <div class="hint">
    <p>{m.password_devices()}</p>
    {#if keys.data?.length}
      <p>{m.password_keys({ names: list(keys.data.map((key) => key.name)) })}</p>
    {:else if keys.problem}
      <p>{m.password_keys_unknown()}</p>
    {/if}
  </div>
</Form>

<style>
  .hint {
    display: grid;
    gap: var(--rf-space-s);
  }
</style>
