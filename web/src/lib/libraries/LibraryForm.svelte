<!-- The form for a new library, and for the name and folders of one that is there. -->
<script lang="ts">
  import type { Library, LibraryDetails, LibraryKind } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { m } from "#messages";
  import Choice from "../Choice.svelte";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ifStillOpen } from "../form.ts";
  import { Problem, refusalOf } from "../problem.ts";
  import { ask } from "../session.svelte.ts";
  import FolderPicker from "./FolderPicker.svelte";

  type Props = {
    /** The one to change. None: a new one. */
    library?: LibraryDetails;
    /** Then a name is there already, to change or keep. */
    isFirst?: boolean;
    onsaved: () => Promise<unknown>;
    /** With the library, once that is saved. */
    close: (saved?: Library) => unknown;
  };
  let { library, isFirst = false, onsaved, close }: Props = $props();

  const id = $props.id();
  const closeSaved = ifStillOpen((saved: Library) => close(saved));
  // svelte-ignore state_referenced_locally (typing must not be lost when the library is loaded again)
  const nameBefore = library?.name ?? "";
  const KINDS: Record<LibraryKind, string> = { films: m.films_title(), series: m.films_series() };
  // Chosen beforehand, because most people begin with these.
  let kind = $state<LibraryKind>("films");
  // svelte-ignore state_referenced_locally (as above)
  let name = $state(isFirst ? KINDS.films : nameBefore);
  $effect(() => {
    const suggested = KINDS[kind];
    if (isFirst && untrack(() => Object.values(KINDS).includes(name))) name = suggested;
  });
  // Only what was changed here, or saving would take back what another admin does in the meantime.
  let added = $state<string[]>([]);
  let leftOut = $state<string[]>([]);
  let own = $derived(library?.folders.map(({ path }) => path) ?? []);
  let folders = $derived(
    [...new Set([...own, ...added])].filter((path) => !leftOut.includes(path)),
  );
  let form: Form;
  let problem = $state("");
  let picker: FolderPicker;
  let choose: HTMLElement;

  async function pick() {
    problem = "";
    problem = (await refusalOf(() => picker.open()))?.message ?? "";
  }

  function add(path: string) {
    form.clear();
    leftOut = leftOut.filter((folder) => folder !== path);
    added.push(path);
  }

  function leaveOut(path: string) {
    form.clear();
    added = added.filter((folder) => folder !== path);
    leftOut.push(path);
    // The button is gone with its line, and the focus would be nowhere.
    choose.focus();
  }

  async function send() {
    if (folders.length === 0) throw new Problem("unprocessable_entity", m.library_no_folder());
    // One that was left out and chosen again is no change.
    const isSame = folders.length === own.length && folders.every((path) => own.includes(path));
    const changed = { ...(name !== nameBefore && { name }), ...(!isSame && { folders }) };
    const refusal = await refusalOf(async () => {
      const saved = library
        ? await ask((client) => client.changeLibrary(library.id, changed))
        : await ask((client) => client.addLibrary({ name, folders, kind }));
      await onsaved();
      await closeSaved(saved);
    });
    if (!refusal) return;
    // Which of the folders it is about.
    const about = refusal.names.map((path) => ` \`${path}\``).join("");
    throw new Problem(refusal.code, refusal.message + about);
  }
</script>

<Form
  bind:this={form}
  button={library ? m.library_save() : m.library_add_button()}
  busy={m.library_busy()}
  missing={m.library_missing()}
  {send}
  oncancel={() => close()}
>
  {#if !library}
    <Choice
      name="kind"
      label={m.library_kind()}
      hint={m.library_kind_hint()}
      options={Object.entries(KINDS).map(([value, label]) => ({ value, label }))}
      bind:value={kind}
    />
  {/if}
  <Field name="name" label={m.name()} hint={m.library_name_hint()} autocomplete="off" bind:value={name} />
  <div class="folders" role="group" aria-labelledby={id}>
    <p {id}><strong>{m.library_folders()}</strong></p>
    <p class="hint">{m.library_folders_hint()}</p>
    {#if folders.length}
      <ul>
        {#each folders as path (path)}
          <li>
            <span>{path}</span>
            <button
              class="quiet"
              type="button"
              aria-label={m.library_leave_out_name({ path })}
              onclick={() => leaveOut(path)}
            >
              {m.library_leave_out()}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
    <button class="second" type="button" bind:this={choose} onclick={pick}>
      {m.library_choose_folder()}
    </button>
    <p class="error" role="alert">{problem}</p>
  </div>
</Form>
<FolderPicker bind:this={picker} onpick={add} />

<style>
  .second {
    margin-top: var(--rf-space-s);
  }

  ul {
    margin-top: var(--rf-space-s);
  }

  li {
    display: flex;
    gap: var(--rf-space-m);
    align-items: center;
    border-bottom: 1px solid var(--rf-line);
  }

  span {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .error:not(:empty) {
    margin-top: var(--rf-space-s);
  }
</style>
