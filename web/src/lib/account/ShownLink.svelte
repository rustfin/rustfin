<!-- A link that was made just now. It is shown once, in a field that selects itself. -->
<script lang="ts">
  import type { NewLink } from "@rustfin/toolkit";
  import { onMount } from "svelte";
  import { m } from "#messages";
  import { once } from "../Row.svelte";
  import { moment } from "../words.ts";
  import Words from "../Words.svelte";

  let { link, close }: { link: NewLink; close: () => void } = $props();

  const id = $props.id();
  let field: HTMLInputElement;
  let said = $state("");

  // What had the focus before made room for this.
  onMount(() => field.focus());

  /** A moment later, because Safari puts the cursor in the field after it says that it has the focus. */
  const mark = () => setTimeout(() => document.activeElement === field && field.select());

  function copy({ currentTarget }: MouseEvent & { currentTarget: HTMLButtonElement }) {
    field.focus();
    field.select();
    // Old, but `navigator.clipboard` doesn't exist on plain http://, and this works on both.
    said = document.execCommand("copy") ? m.shown_copied() : m.shown_not_copied();
    currentTarget.focus();
  }
</script>

<div class="link">
  <p>
    {link.kind === "invite"
      ? m.shown_invite({ time: moment(link.ends_at) })
      : m.shown_reset({ name: link.account_name ?? "", time: moment(link.ends_at) })}
  </p>
  <div>
    <label for={id}>{m.shown_label()}</label>
    <input
      {id}
      class="code"
      readonly
      value={link.address ?? location.origin + link.path}
      aria-describedby="{id}-once"
      bind:this={field}
      onfocus={mark}
      onclick={mark}
    />
  </div>
  <p class="hint" id="{id}-once">{m.shown_once()}</p>
  {#if !link.address}<p><Words text={m.shown_at_home()} /></p>{/if}
  <div class="buttons">
    <button type="button" onclick={copy}>{m.shown_copy()}</button>
    <button class="quiet" type="button" onclick={once(close)}>{m.shown_close()}</button>
  </div>
  <p role="status">{said}</p>
</div>

<style>
  .link {
    display: grid;
    gap: var(--rf-space-m);
  }

  input {
    margin-top: calc(var(--rf-focus-width) + var(--rf-focus-gap) + var(--rf-space-xs));
  }

  .buttons {
    display: flex;
    gap: var(--rf-space-l);
  }

  .buttons :first-child {
    flex: 1;
  }

  /* The dialog stays the same size when the word comes. */
  [role="status"] {
    min-height: 1lh;
  }
</style>
