<!-- For admins: the libraries and their folders, and the key for film information. -->
<script lang="ts">
  import { tick } from "svelte";
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import AddLibrary from "../libraries/AddLibrary.svelte";
  import Library from "../libraries/Library.svelte";
  import TmdbKey from "../libraries/TmdbKey.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import TopBar from "../TopBar.svelte";
  import TryAgain from "../TryAgain.svelte";

  const libraries = new Loaded(
    (options) => ask((client) => client.listLibraryDetails(options)),
    "libraries_changed",
  );
  const tmdb = new Loaded((options) => ask((client) => client.getTmdb(options)), "titles_changed");
  let add = $state<HTMLElement>();
  let isAdding = $state(false);
  let said = $state("");
</script>

<Frame title={m.libraries_title()} isWide>
  {#snippet bar()}<TopBar />{/snippet}
  {#if libraries.data}
    <p>{libraries.data.length ? m.libraries_text() : m.libraries_none()}</p>
    <button
      class="second"
      type="button"
      bind:this={add}
      onclick={() => {
        said = "";
        isAdding = true;
      }}
    >
      {m.library_add()}
    </button>
    <p role="status">{said}</p>
    {#each libraries.data as library (library.id)}
      <Library
        {library}
        hasKey={tmdb.data?.has_key}
        onchanged={() => libraries.load()}
        onremoved={async () => {
          await tick();
          add?.focus();
        }}
      />
    {/each}
    <TmdbKey {tmdb} />
  {:else if libraries.problem}
    <TryAgain message={libraries.problem.message} again={() => libraries.load()} />
  {/if}
</Frame>

<AddLibrary
  bind:isOpen={isAdding}
  isFirst={libraries.data?.length === 0}
  onsaved={() => libraries.load()}
  onadded={({ name, kind }) => (said = m.library_added({ name, kind }))}
/>

<style>
  button {
    margin-top: var(--rf-space-l);
  }

  [role="status"]:not(:empty) {
    margin-top: var(--rf-space-s);
  }
</style>
