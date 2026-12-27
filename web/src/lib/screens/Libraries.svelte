<!-- For admins: the libraries and their folders, and the key for film information. -->
<script lang="ts">
  import { tick } from "svelte";
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import Library from "../libraries/Library.svelte";
  import LibraryForm from "../libraries/LibraryForm.svelte";
  import TmdbKey from "../libraries/TmdbKey.svelte";
  import Reveal from "../Reveal.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import TopBar from "../TopBar.svelte";
  import TryAgain from "../TryAgain.svelte";

  const libraries = new Loaded(
    (options) => ask((client) => client.listLibraryDetails(options)),
    "libraries_changed",
  );
  const tmdb = new Loaded((options) => ask((client) => client.getTmdb(options)), "titles_changed");
  let add = $state<HTMLElement>();
</script>

<Frame title={m.libraries_title()} isWide>
  {#snippet bar()}<TopBar />{/snippet}
  {#if libraries.data}
    <p>{libraries.data.length ? m.libraries_text() : m.libraries_none()}</p>
    <div class="add" bind:this={add}>
      <Reveal label={m.library_add()}>
        {#snippet children(close)}
          <LibraryForm
            onsaved={async (name) => {
              await libraries.load();
              await close(m.library_added({ name }));
            }}
            close={() => close()}
          />
        {/snippet}
      </Reveal>
    </div>
    {#each libraries.data as library (library.id)}
      <Library
        {library}
        hasKey={tmdb.data?.has_key}
        onchanged={() => libraries.load()}
        onremoved={async () => {
          await tick();
          add?.querySelector<HTMLElement>("button, input")?.focus();
        }}
      />
    {/each}
    <TmdbKey {tmdb} />
  {:else if libraries.problem}
    <TryAgain message={libraries.problem.message} again={() => libraries.load()} />
  {/if}
</Frame>

<style>
  .add {
    margin-top: var(--rf-space-l);
  }
</style>
