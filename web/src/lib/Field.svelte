<!-- One field of a form: its name, what to know before typing, and a button that shows a password. -->
<script lang="ts">
  import type { HTMLInputAttributes } from "svelte/elements";
  import { m } from "#messages";
  import { getForm } from "./form.ts";
  import Words from "./Words.svelte";

  type Props = HTMLInputAttributes & {
    name: string;
    label: string;
    value: string;
    hint?: string;
  };
  let {
    name,
    label,
    value = $bindable(),
    hint,
    type = "text",
    required = true,
    ...rest
  }: Props = $props();

  const id = $props.id();
  const form = getForm();
  let isShown = $state(false);
</script>

<div>
  <label for={id}>{label}</label>
  {#if hint}<p class="hint" id="{id}-hint"><Words text={hint} /></p>{/if}
  <input
    {id}
    {name}
    {required}
    type={isShown ? "text" : type}
    autocapitalize="none"
    spellcheck="false"
    aria-invalid={form.wrong === name}
    aria-describedby="{hint ? `${id}-hint ` : ''}{form.errorId}"
    bind:value
    {...rest}
  />
  {#if type === "password"}
    <button class="quiet" type="button" onclick={() => (isShown = !isShown)}>
      {isShown ? m.hide_password() : m.show_password()}
    </button>
  {/if}
</div>

<style>
  .hint {
    margin-top: var(--rf-space-xs);
  }

  /* The frame of the focus must not touch the words above it. */
  input {
    margin-top: calc(var(--rf-focus-width) + var(--rf-focus-gap) + var(--rf-space-xs));
  }

  .quiet {
    margin-top: var(--rf-space-s);
  }
</style>
