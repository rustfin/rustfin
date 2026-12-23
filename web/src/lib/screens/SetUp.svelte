<!-- The set-up screen: makes the first admin, or says why that can't be done from here. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ask, enter } from "../session.svelte.ts";
  import Code from "../setup/Code.svelte";
  import DataLost from "../setup/DataLost.svelte";
  import Page from "../setup/Page.svelte";
  import { Setup } from "../setup/status.svelte.ts";

  const setup = new Setup();
  // Here, so that nothing typed is lost while the page says that a backup is being restored.
  let code = $state("");
  let name = $state("");
  let password = $state("");

  const send = () => setup.use(() => enter(ask((client) => client.setUp({ code, name, password }))));
</script>

<Page {setup} title={m.set_up_title()} {code}>
  <DataLost {setup} />
  <Form
    button={m.set_up_button()}
    busy={m.set_up_busy()}
    missing={m.set_up_missing()}
    faults={{ wrong_code: "code", unprocessable_entity: "name", password_too_weak: "password" }}
    {send}
  >
    <Code bind:value={code} />
    <Field
      name="name"
      label={m.set_up_name()}
      hint={m.set_up_name_hint()}
      autocomplete="username"
      bind:value={name}
    />
    <Field
      name="password"
      label={m.password()}
      hint={m.password_rule_admin()}
      type="password"
      autocomplete="new-password"
      bind:value={password}
    />
  </Form>
  <a class="quiet" href="/set-up/restore">{m.set_up_restore()}</a>
</Page>

<style>
  a {
    margin-top: var(--rf-space-m);
  }
</style>
