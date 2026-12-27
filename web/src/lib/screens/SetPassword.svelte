<!-- The page of a reset link: sets a new password, and says whether the account can be used again. -->
<script lang="ts">
  import type { Reason } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import Frame from "../Frame.svelte";
  import OpenedLink, { type Opened } from "../OpenedLink.svelte";
  import { ask, whoIsHere } from "../session.svelte.ts";
  import Whose from "../Whose.svelte";
  import { reasons } from "../words.ts";

  let password = $state("");
  let done = $state.raw<{ name: string; off: Reason[]; who: string | undefined }>();

  const nameIn = ({ link }: Opened) => link.name ?? "";

  const send = (opened: Opened) =>
    opened.use(async () => {
      const { off } = await ask((client) => client.resetPassword({ secret: opened.secret, password }));
      // The new password signed that account out, here too. No answer to this changes that it counts.
      const who = await whoIsHere().catch(() => undefined);
      done = { name: nameIn(opened), off, who };
    });
</script>

{#if done}
  <Frame title={m.reset_done_title()}>
    {#if done.off.length > 0}
      <p role="alert">{m.reset_done_off({ name: done.name, reasons: reasons(done.off) })}</p>
      <a class="quiet" href="/">{m.error_home()}</a>
    {:else if done.who}
      <p role="alert">{m.reset_done_other({ name: done.name, who: done.who })}</p>
      <a class="button" href="/account">{m.reset_go_account()}</a>
    {:else}
      <p role="alert">{m.reset_done({ name: done.name })}</p>
      <a class="button" href="/sign-in?name={encodeURIComponent(done.name)}">{m.sign_in_button()}</a>
    {/if}
  </Frame>
{:else}
  <OpenedLink kind="reset" title={m.reset_title()}>
    {#snippet children(opened)}
      <div class="before">
        <p>{m.reset_for({ name: nameIn(opened) })}</p>
        {#if opened.who && opened.who !== nameIn(opened)}
          <p class="hint">{m.reset_signed_in({ name: opened.who })}</p>
        {/if}
      </div>
      <Form
        button={m.password_save()}
        busy={m.password_busy()}
        missing={m.reset_missing()}
        faults={{ conflict: "password", password_too_weak: "password" }}
        send={() => send(opened)}
      >
        <Whose name={nameIn(opened)} />
        <Field
          name="password"
          label={m.password_new()}
          hint={opened.link.role === "admin" ? m.password_rule_admin() : m.password_rule_regular()}
          type="password"
          autocomplete="new-password"
          bind:value={password}
        />
        <p class="hint">{m.reset_devices({ name: nameIn(opened) })}</p>
      </Form>
    {/snippet}
  </OpenedLink>
{/if}

<style>
  .before {
    display: grid;
    gap: var(--rf-space-s);
    margin-bottom: var(--rf-space-l);
  }

  .button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }

  .quiet {
    margin-top: var(--rf-space-s);
  }
</style>
