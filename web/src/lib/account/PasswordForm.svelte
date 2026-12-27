<!-- The form for a new password. Afterwards it names your API keys, because those go on working. -->
<script lang="ts">
  import type { Account } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ifStillOpen } from "../form.ts";
  import { ask, reload } from "../session.svelte.ts";
  import Whose from "../Whose.svelte";
  import { list } from "../words.ts";

  let { me, close }: { me: Account; close: (said?: string) => void } = $props();

  let current = $state("");
  let fresh = $state("");
  const closeSaved = ifStillOpen((said: string) => close(said));

  async function send() {
    await ask((client) => client.changeMyPassword({ current, new: fresh }));
    // The other devices are gone from the list below.
    reload();
    // Not before: the server wants the password for this list, and has just seen it.
    const keys = await ask((client) => client.listMyApiKeys()).catch(() => []);
    const names = list(keys.map((key) => key.name));
    await closeSaved(
      names ? `${m.password_changed()} ${m.password_keys({ names })}` : m.password_changed(),
    );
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
  <Whose name={me.name} />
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
  <p class="hint">{m.password_devices()}</p>
</Form>
