<!-- The owner's key for TMDb, where film information comes from. The server never shows it again. -->
<script lang="ts">
  import type { Tmdb } from "@rustfin/toolkit";
  import { m } from "#messages";
  import { refusalOf } from "../problem.ts";
  import Reveal from "../Reveal.svelte";
  import { once } from "../Row.svelte";
  import { ask, type Loaded } from "../session.svelte.ts";
  import KeyForm from "./KeyForm.svelte";
  import TmdbNotice from "./TmdbNotice.svelte";

  let { tmdb }: { tmdb: Loaded<Tmdb> } = $props();

  let problem = $state("");
  let heading: HTMLElement;

  async function remove() {
    const refusal = await refusalOf(() => ask((client) => client.removeTmdbKey()));
    problem = refusal?.message ?? "";
    await tmdb.load();
    // The button is gone, and the focus would be nowhere.
    if (!refusal) heading.focus();
  }
</script>

<section>
  <h2 bind:this={heading} tabindex="-1">{m.tmdb_title()}</h2>
  {#if tmdb.data}
    <p>{tmdb.data.has_key ? m.tmdb_has_key() : m.tmdb_no_key()}</p>
    {#if tmdb.data.problem}<p class="error" role="alert">{tmdb.data.problem.message}</p>{/if}
    {#if !tmdb.data.has_key}
      <p>
        {m.tmdb_where()}
        <a href="https://www.themoviedb.org/settings/api">{m.tmdb_where_link()}</a>
      </p>
    {/if}
    <div class="buttons">
      <Reveal label={tmdb.data.has_key ? m.tmdb_change() : m.tmdb_add()}>
        {#snippet children(close)}
          <KeyForm onsaved={() => tmdb.load()} {close} />
        {/snippet}
      </Reveal>
      {#if tmdb.data.has_key}
        <button class="quiet" type="button" onclick={once(remove)}>{m.tmdb_remove()}</button>
      {/if}
    </div>
    <p class="error" role="alert">{problem}</p>
  {:else if tmdb.problem}
    <p role="alert">{tmdb.problem.message}</p>
  {/if}
  <TmdbNotice />
</section>

<style>
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-l);
    align-items: start;
  }

  .buttons > :global(div:has(form)) {
    flex: 1 1 100%;
  }
</style>
