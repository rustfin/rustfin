<!-- The sign-in screen. -->
<script lang="ts">
  import { page } from "$app/state";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import Frame from "../Frame.svelte";
  import { ask, enter, session } from "../session.svelte.ts";
  import Spot from "../Spot.svelte";

  // Filled in for whoever just set a new password.
  let name = $state(page.url.searchParams.get("name") ?? "");
  let password = $state("");

  const send = () =>
    enter(
      ask((client) => client.signIn({ name, password })),
      page.url.searchParams,
    );
</script>

<Frame title={m.sign_in_title()}>
  {#if session.wasSignedOut}<p class="note">{m.sign_in_signed_out()}</p>{/if}
  <Form
    button={m.sign_in_button()}
    busy={m.sign_in_busy()}
    missing={m.sign_in_missing()}
    faults={{ unauthorized: "password" }}
    {send}
  >
    <Field name="name" label={m.name()} autocomplete="username" bind:value={name} />
    <Field
      name="password"
      label={m.password()}
      type="password"
      autocomplete="current-password"
      bind:value={password}
    />
  </Form>
  <!-- The browser's own word for it: https://, or this same machine. -->
  {#if !isSecureContext}<p class="hint plain">{m.sign_in_not_encrypted()}</p>{/if}
  <Spot name="sign-in.below" />
</Frame>

<style>
  .note {
    margin-bottom: var(--rf-space-l);
  }

  .plain {
    margin-top: var(--rf-space-l);
  }
</style>
