<!-- The dialog to choose a folder on the server: go through them, or type the path. -->
<script lang="ts">
  import type { ServerFolder } from "@rustfin/toolkit";
  import { tick } from "svelte";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { Problem, refusalOf } from "../problem.ts";
  import { ask } from "../session.svelte.ts";

  let { onpick }: { onpick: (path: string) => void } = $props();

  let shown = $state.raw<ServerFolder>();
  let path = $state("");
  let problem = $state("");
  /** Goes up with everything that is asked, and when the dialog closes: only an answer to the last thing counts. */
  let turn = 0;
  let list = $state<HTMLElement>();
  let form = $state<Form>();

  const look = (path?: string) =>
    ask((client) => client.listServerFolders(path === undefined ? {} : { path }));

  function show(folder: ServerFolder) {
    shown = folder;
    path = folder.path;
    form?.clear();
  }

  /** Throws what kept it from opening: the server may want the password first. */
  export async function open() {
    problem = "";
    const mine = ++turn;
    const folder = await look();
    if (mine === turn) show(folder);
  }

  function close() {
    turn += 1;
    shown = undefined;
  }

  const inside = (name: string) => `${shown!.path.replace(/\/$/, "")}/${name}`;

  async function go(to: string) {
    const mine = ++turn;
    let folder: ServerFolder | undefined;
    const refusal = await refusalOf(async () => (folder = await look(to)));
    if (mine !== turn) return;
    problem = refusal?.message ?? "";
    if (!folder) return;
    show(folder);
    // The button that was pressed is gone.
    await tick();
    list?.scrollTo(0, 0);
    list?.querySelector("button")?.focus();
  }

  async function use() {
    problem = "";
    const mine = ++turn;
    const folder = await look(path.trim());
    if (mine !== turn) return;
    if (!folder.is_readable) throw new Problem("conflict", m.folder_unreadable());
    onpick(folder.path);
    close();
  }
</script>

<Dialog isOpen={!!shown} title={m.folder_title()} onclose={close}>
  {#if shown}
    <div class="form">
      <Form
        bind:this={form}
        button={m.folder_use()}
        busy={m.library_busy()}
        missing={m.folder_missing()}
        faults={{ not_found: "folder", unprocessable_entity: "folder", conflict: "folder" }}
        send={use}
        oncancel={close}
      >
        <div>
          <p class="unseen" role="status">
            {m.folder_inside({ path: shown.path, count: shown.folders.length })}
          </p>
          <ul bind:this={list} aria-label={m.folder_list()}>
            {#if shown.parent}
              <li>
                <button type="button" onclick={() => go(shown!.parent!)}>
                  <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 19V6m-6 6 6-6 6 6" /></svg>
                  {m.folder_up()}
                </button>
              </li>
            {/if}
            {#each shown.folders as name (name)}
              <li>
                <button type="button" onclick={() => go(inside(name))}>
                  <svg viewBox="0 0 24 24" aria-hidden="true">
                    <path d="M3 7a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z" />
                  </svg>
                  {name}
                </button>
              </li>
            {/each}
            {#if !shown.is_readable}
              <li class="empty">{m.folder_unreadable()}</li>
            {:else if shown.folders.length === 0}
              <li class="empty">{m.folder_none()}</li>
            {/if}
          </ul>
          <p class="error" role="alert">{problem}</p>
        </div>
        <Field name="folder" label={m.folder_path()} autocomplete="off" bind:value={path} />
      </Form>
    </div>
  {/if}
</Dialog>

<style>
  ul {
    margin-top: var(--rf-space-m);
    /* It ends in the middle of a row, so that everyone sees that it goes on. */
    height: calc(2.5 * var(--rf-target));
    overflow-y: auto;
    border: 1px solid var(--rf-line);
    border-radius: var(--rf-radius);
    overscroll-behavior: contain;
  }

  button {
    display: flex;
    gap: var(--rf-space-m);
    align-items: center;
    width: 100%;
    padding-inline: var(--rf-space-m);
    font-weight: 400;
    color: inherit;
    text-align: start;
    background: none;
    border-radius: 0;
    --rf-focus-gap: calc(-1 * var(--rf-focus-width));
  }

  button:hover {
    background: var(--rf-line);
  }

  svg {
    flex: none;
    width: 1.5rem;
    height: 1.5rem;
    fill: none;
    stroke: var(--rf-quiet);
    stroke-width: 1.75;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .empty {
    padding: var(--rf-space-m);
    color: var(--rf-quiet);
  }

  @media (min-height: 40rem) {
    ul {
      height: calc(5.5 * var(--rf-target));
    }
  }

  @media (min-height: 56rem) {
    ul {
      height: calc(8.5 * var(--rf-target));
    }
  }

  /*
   * In sight however long the rest is, for which all of it is in the form. Over the space at its end too. In a window
   * that is small for its text they would cover the rest: there they are far below their place, and so stay in it.
   * Not a media query, which knows nothing of the size of the text here.
   */
  .form :global(.buttons) {
    position: sticky;
    bottom: min(-1 * var(--rf-space-l), (100vh - 19rem) * 100, (100vw - 18rem) * 100);
    padding-block: var(--rf-space-s) var(--rf-space-l);
    margin-block: calc(-1 * var(--rf-space-s)) calc(-1 * var(--rf-space-l));
    background: var(--rf-raised);
  }

  /* What gets the focus is never below them. */
  :global(dialog):has(> .form) {
    scroll-padding-bottom: calc(var(--rf-target) + var(--rf-space-s) + var(--rf-space-l));
  }

  .error:not(:empty) {
    margin-top: var(--rf-space-s);
  }
</style>
