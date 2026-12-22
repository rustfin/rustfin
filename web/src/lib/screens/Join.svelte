<!-- The page of an invite: makes the account, and goes on signed in. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import OpenedLink, { type Opened } from "../OpenedLink.svelte";
  import { ask, enter } from "../session.svelte.ts";

  let name = $state("");
  let password = $state("");

  const send = ({ secret, use }: Opened) =>
    use(() => enter(ask((client) => client.join({ secret, name, password }))));
</script>

<OpenedLink kind="invite" title={m.join_title()}>
  {#snippet children(opened)}
    <div class="before">
      <p>{m.join_text()}</p>
      {#if opened.who}
        <p>{m.join_signed_in({ name: opened.who })}</p>
        <a class="quiet" href="/account">{m.join_stay({ name: opened.who })}</a>
      {/if}
    </div>
    <Form
      button={m.join_button()}
      busy={m.join_busy()}
      missing={m.join_missing()}
      faults={{ conflict: "name", unprocessable_entity: "name", password_too_weak: "password" }}
      send={() => send(opened)}
    >
      <Field
        name="name"
        label={m.set_up_name()}
        hint={m.join_name_hint()}
        autocomplete="username"
        bind:value={name}
      />
      <Field
        name="password"
        label={m.password()}
        hint={m.password_rule_regular()}
        type="password"
        autocomplete="new-password"
        bind:value={password}
      />
    </Form>
  {/snippet}
</OpenedLink>

<style>
  .before {
    display: grid;
    justify-items: start;
    gap: var(--rf-space-s);
    margin-bottom: var(--rf-space-l);
  }
</style>
