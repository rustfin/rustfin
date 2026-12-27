<!-- The dialog that asks for the password again. `ask()` opens it when the server wants that. -->
<script lang="ts">
  import { m } from "#messages";
  import Dialog from "./Dialog.svelte";
  import Field from "./Field.svelte";
  import Form from "./Form.svelte";
  import { ask, passwordTyped, session } from "./session.svelte.ts";
  import Whose from "./Whose.svelte";

  let password = $state("");

  async function send() {
    await ask((client) => client.confirmPassword({ password }));
    end(true);
  }

  function end(isRight: boolean) {
    password = "";
    passwordTyped(isRight);
  }
</script>

<Dialog isOpen={session.isAsking} title={m.again_title()} onclose={() => end(false)}>
  <p class="hint">{m.again_text()}</p>
  <Form
    button={m.again_button()}
    busy={m.again_busy()}
    missing={m.again_missing()}
    faults={{ wrong_password: "password" }}
    {send}
    oncancel={() => end(false)}
  >
    <Whose name={session.me?.account?.name ?? ""} />
    <Field
      name="password"
      label={m.password()}
      type="password"
      autocomplete="current-password"
      bind:value={password}
    />
  </Form>
</Dialog>

<style>
  p {
    margin-bottom: var(--rf-space-l);
  }
</style>
