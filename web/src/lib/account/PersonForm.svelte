<!-- The form for a new person. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ifStillOpen } from "../form.ts";
  import { ask } from "../session.svelte.ts";

  type Props = { onadded: () => Promise<void>; close: (said?: string) => void };
  let { onadded, close }: Props = $props();

  const id = $props.id();
  let name = $state("");
  let password = $state("");
  let isAdmin = $state(false);
  const closeSaved = ifStillOpen((said: string) => close(said));

  async function send() {
    const role = isAdmin ? "admin" : "regular";
    const added = await ask((client) => client.addAccount({ name, password, role }));
    await onadded();
    await closeSaved(m.people_added({ name: added.name }));
  }
</script>

<Form
  button={m.people_add_button()}
  busy={m.people_add_busy()}
  missing={m.people_add_missing()}
  faults={{ conflict: "name", unprocessable_entity: "name", password_too_weak: "password" }}
  {send}
  oncancel={() => close()}
>
  <Field name="name" label={m.name()} autocomplete="off" bind:value={name} />
  <Field
    name="password"
    label={m.people_add_password()}
    hint={isAdmin ? m.password_rule_admin() : m.password_rule_regular()}
    type="password"
    autocomplete="new-password"
    bind:value={password}
  />
  <div>
    <label class="tick">
      <input type="checkbox" bind:checked={isAdmin} aria-describedby={id} />{m.people_add_admin()}
    </label>
    <p class="hint" {id}>{m.people_add_admin_hint()}</p>
  </div>
</Form>
