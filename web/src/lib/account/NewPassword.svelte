<!-- In a dialog: the two ways to get someone a new password, and then the link for it. -->
<script lang="ts">
  import type { Account, NewLink } from "@rustfin/toolkit";
  import { tick } from "svelte";
  import { m } from "#messages";
  import { refusalOf } from "../problem.ts";
  import { once } from "../Row.svelte";
  import { ask } from "../session.svelte.ts";
  import Words from "../Words.svelte";
  import { needAddress } from "./need-address.ts";
  import ShownLink from "./ShownLink.svelte";

  type Props = { person: Account; isMe: boolean; onchanged: () => void; close: () => void };
  let { person, isMe, onchanged, close }: Props = $props();

  let changed = $state.raw<Account>();
  let isKeptOut = $derived((changed ?? person).off.includes("needs_password"));
  let link = $state.raw<NewLink>();
  let problem = $state("");
  /** What was pressed, until the server has answered. */
  let busy = $state<"link" | "keep out">();
  let text = $state<HTMLElement>();

  /** One at a time: a second link would end the first while someone copies it. */
  async function press(what: typeof busy, work: () => Promise<void>) {
    if (busy) return;
    busy = what;
    problem = "";
    problem = (await refusalOf(work))?.message ?? "";
    busy = undefined;
  }

  const makeLink = () =>
    press("link", async () => {
      await needAddress();
      link = await ask((client) => client.addResetLink(person.id));
      onchanged();
    });

  const keepOut = () =>
    press("keep out", async () => {
      changed = await ask((client) => client.requireNewPassword(person.id));
      onchanged();
      await tick();
      // The button is gone. Not on the other one: Enter may still be held.
      text?.focus();
    });
</script>

{#if link}
  <ShownLink {link} {close} />
{:else}
  <!-- `once`, because the click that opened the dialog can be half a double click, and lands here. -->
  <div class="ways">
    <p bind:this={text} tabindex="-1">
      {isKeptOut ? m.renew_kept_out({ name: person.name }) : m.renew_link({ name: person.name })}
    </p>
    <button type="button" onclick={once(makeLink)}>{busy === "link" ? m.renew_busy() : m.renew_link_button()}</button>
    {#if !isKeptOut}
      <p>{isMe ? m.renew_keep_out_me() : m.renew_keep_out({ name: person.name })}</p>
      <button class="second" type="button" onclick={once(keepOut)}>{busy === "keep out" ? m.renew_busy() : m.renew_keep_out_button()}</button>
    {/if}
    <p class="error" role="alert"><Words text={problem} /></p>
    <!-- svelte-ignore a11y_autofocus (the safe answer first: Enter opened this, and may still be held) -->
    <button class="quiet" type="button" autofocus onclick={close}>{m.cancel()}</button>
  </div>
{/if}

<style>
  .ways {
    display: grid;
    gap: var(--rf-space-m);
  }

  .quiet {
    justify-self: start;
  }
</style>
