<!-- The form for an invite: what whoever joins with it may see. -->
<script lang="ts">
  import type { Library, NewLink } from "@rustfin/toolkit";
  import { SvelteSet } from "svelte/reactivity";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { Problem } from "../problem.ts";
  import { ask, reload } from "../session.svelte.ts";
  import { needAddress } from "./need-address.ts";

  type Props = {
    libraries: Library[];
    onmade: (link: NewLink) => void;
    close: (said?: string) => Promise<void>;
  };
  let { libraries, onmade, close }: Props = $props();

  const id = $props.id();
  let age = $state("");
  const ticked = new SvelteSet<string>();

  async function send() {
    await needAddress();
    const link = await ask((client) =>
      client.addInvite({
        rating_cap: age.trim() ? Number(age) : null,
        // Only those in the list: one that was removed can't be unticked any more.
        libraries: libraries.map((library) => library.id).filter((id) => ticked.has(id)),
      }),
    ).catch((problem) => {
      // A library was removed meanwhile.
      if (problem instanceof Problem && problem.code === "unprocessable_entity") reload();
      throw problem;
    });
    reload();
    // First, so the browser gives the focus back to the button when the link's dialog closes.
    await close();
    onmade(link);
  }
</script>

<Form
  button={m.invite_button()}
  busy={m.invite_busy()}
  missing={m.invite_wrong_age()}
  {send}
  oncancel={() => close()}
>
  <Field
    name="age"
    label={m.invite_age()}
    hint={m.invite_age_hint()}
    inputmode="numeric"
    pattern="\s*(\d|1[0-8])\s*"
    autocomplete="off"
    required={false}
    bind:value={age}
  />
  {#if libraries.length > 0}
    <fieldset aria-describedby={id}>
      <legend>{m.invite_libraries()}</legend>
      <p class="hint" {id}>{m.invite_libraries_hint()}</p>
      {#each libraries as library (library.id)}
        <label class="tick">
          <input
            type="checkbox"
            checked={ticked.has(library.id)}
            onchange={({ currentTarget }) =>
              currentTarget.checked ? ticked.add(library.id) : ticked.delete(library.id)}
          />
          {library.name}
        </label>
      {/each}
    </fieldset>
  {/if}
</Form>

<style>
  fieldset {
    min-width: 0;
    padding: 0;
    margin: 0;
    border: 0;
  }

  legend {
    padding: 0;
    font-weight: 600;
  }
</style>
