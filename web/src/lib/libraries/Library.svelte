<!-- One library: its folders, how a look through it goes, and what an admin can do with it. -->
<script lang="ts">
  import type { LibraryDetails, LibraryFolder } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import Menu from "../Menu.svelte";
  import Moving from "../Moving.svelte";
  import { refusalOf } from "../problem.ts";
  import Row, { once } from "../Row.svelte";
  import { ask } from "../session.svelte.ts";
  import { moment } from "../words.ts";
  import LibraryForm from "./LibraryForm.svelte";

  type Props = {
    library: LibraryDetails;
    /** The server can ask TMDb about what is in it. Without a key the part about that says what to do. */
    hasKey: boolean | undefined;
    onchanged: () => Promise<unknown>;
    /** It is gone, and so is what had the focus. */
    onremoved: () => void;
  };
  let { library, hasKey, onchanged, onremoved }: Props = $props();

  let heading: HTMLElement;
  let said = $state("");
  let problem = $state("");
  let refused = $state<{ path: string; message?: string | undefined }>();
  let isChanging = $state(false);
  let isLeaving = $state(false);
  let emptying = $state<string>();

  let isConfirmed = $derived(library.folders.some(({ state }) => state !== "not_confirmed"));
  let { kind } = $derived(library);
  let count = $derived(kind === "series" ? library.series : library.films);
  /** Not while more still comes, which the server hasn't asked about yet. */
  let unmatched = $derived(hasKey && !library.looking ? library.unmatched : 0);
  // Nothing about what isn't known yet: a number there would only be a 0.
  let facts = $derived(
    [
      ...(library.looked_at || count
        ? kind === "series"
          ? [m.library_series({ count }), m.library_episodes({ count: library.episodes })]
          : [m.library_films({ count })]
        : []),
      library.looked_at
        ? m.library_looked({ time: moment(library.looked_at) })
        : !library.looking && isConfirmed && m.library_not_looked(),
      unmatched && m.library_unmatched({ count: unmatched }),
      library.broken && m.library_broken({ count: library.broken }),
    ].filter(Boolean),
  );

  const ABOUT: Record<LibraryFolder["state"], (count: number) => string> = {
    ready: (count) => (library.looked_at || count ? m.folder_ready({ count }) : ""),
    offline: () => m.folder_offline({ kind }),
    not_confirmed: () => m.folder_not_confirmed(),
  };

  async function look() {
    said = "";
    const refusal = await refusalOf(() => ask((client) => client.lookThroughLibrary(library.id)));
    problem = refusal?.message ?? "";
    if (!refusal) said = m.library_look_begins();
    await onchanged();
  }

  async function change(path: string, work: () => Promise<unknown>) {
    const refusal = await refusalOf(work);
    refused = { path, message: refusal?.message };
    await onchanged();
    // The button is gone, and the focus would be nowhere.
    if (!refusal) heading.focus();
  }

  const confirm = (path: string) =>
    change(path, () => ask((client) => client.confirmFolder(library.id, { path })));

  function empty(path: string) {
    emptying = undefined;
    return change(path, () => ask((client) => client.confirmEmptyFolder(library.id, { path })));
  }

  async function remove() {
    isLeaving = false;
    const refusal = await refusalOf(() => ask((client) => client.removeLibrary(library.id)));
    problem = refusal?.message ?? "";
    await onchanged();
    if (!refusal) onremoved();
  }
</script>

<section>
  <div class="top">
    <h2 bind:this={heading} tabindex="-1">{library.name}</h2>
    <Menu label={m.library_more({ name: library.name })}>
      <button
        type="button"
        aria-label={m.library_look_name({ name: library.name })}
        onclick={once(look)}
      >
        {m.library_look()}
      </button>
      <button
        type="button"
        aria-label={m.library_change_name({ name: library.name })}
        onclick={() => (isChanging = true)}
      >
        {m.library_change()}
      </button>
      <button
        class="danger"
        type="button"
        aria-label={m.library_remove_name({ name: library.name })}
        onclick={() => (isLeaving = true)}
      >
        {m.library_remove()}
      </button>
    </Menu>
  </div>
  <ul class="facts">
    {#each facts as fact (fact)}<li>{fact}</li>{/each}
  </ul>
  {#if unmatched}<p class="hint">{m.library_unmatched_help({ kind })}</p>{/if}
  {#if library.looking}
    <div>
      <p class="hint">{m.library_looking(library.looking)}</p>
      <Moving />
    </div>
  {/if}
  <ul>
    {#each library.folders as { path, state, files } (path)}
      <Row
        name={path}
        about={ABOUT[state](files)}
        problem={refused?.path === path ? refused.message : undefined}
      >
        {#if state === "not_confirmed"}
          <button
            class="second"
            type="button"
            aria-label={m.folder_confirm_name({ path })}
            onclick={once(() => confirm(path))}
          >
            {m.folder_confirm()}
          </button>
        {:else if state === "offline"}
          <button
            class="quiet"
            type="button"
            aria-label={m.folder_empty_name({ path })}
            onclick={() => (emptying = path)}
          >
            {m.folder_empty()}
          </button>
        {/if}
      </Row>
    {/each}
  </ul>
  <p class="hint" role="status">{said}</p>
  <p class="error" role="alert">{problem}</p>
</section>

<Dialog
  isOpen={isChanging}
  title={m.library_change_name({ name: library.name })}
  isCalm
  onclose={() => (isChanging = false)}
>
  <LibraryForm
    {library}
    onsaved={onchanged}
    close={() => (isChanging = false)}
  />
</Dialog>

<Dialog
  isOpen={isLeaving}
  title={m.library_remove_title({ name: library.name })}
  onclose={() => (isLeaving = false)}
>
  <p>{m.library_remove_text({ kind })}</p>
  {@render answers(m.library_remove(), remove, () => (isLeaving = false))}
</Dialog>

<Dialog
  isOpen={emptying !== undefined}
  title={m.folder_empty_title()}
  onclose={() => (emptying = undefined)}
>
  <p>{m.folder_empty_text({ path: emptying!, kind })}</p>
  {@render answers(m.folder_empty(), () => empty(emptying!), () => (emptying = undefined))}
</Dialog>

{#snippet answers(yes: string, work: () => unknown, close: () => unknown)}
  <div class="answers">
    <!-- Not the loud button: this is the one that takes something away. -->
    <button class="second" type="button" onclick={once(work)}>{yes}</button>
    <!-- svelte-ignore a11y_autofocus (the safe answer first: Enter opened this, and may still be held) -->
    <button class="quiet" type="button" autofocus onclick={close}>{m.cancel()}</button>
  </div>
{/snippet}

<style>
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-l);
    color: var(--rf-quiet);
  }

  .top {
    display: flex;
    gap: var(--rf-space-m);
    align-items: start;
    justify-content: space-between;
  }

  h2 {
    /* In the middle of the button beside it, while it is one line. */
    padding-block: calc((var(--rf-target) - 1.25em) / 2);
  }

  /* The room is in the line above. */
  .top + .facts {
    margin-top: calc(-1 * var(--rf-space-m));
  }

  .hint:empty,
  .error:empty {
    display: none;
  }

  /* Clear of the words above it on a phone. */
  ul .second {
    margin-block: var(--rf-space-s);
  }

  .answers {
    display: flex;
    gap: var(--rf-space-l);
    margin-top: var(--rf-space-l);
  }

  .answers :first-child {
    flex: 1;
  }
</style>
