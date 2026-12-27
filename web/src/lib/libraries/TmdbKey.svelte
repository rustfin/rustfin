<!-- The owner's key for TMDb, where film information comes from. The server never shows it again. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { refusalOf } from "../problem.ts";
  import Reveal from "../Reveal.svelte";
  import { once } from "../Row.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import TmdbNotice from "./TmdbNotice.svelte";

  const tmdb = new Loaded(
    (options) => ask((client) => client.getTmdb(options)),
    "titles_changed",
  );
  let key = $state("");
  let problem = $state("");
  let heading: HTMLElement;

  async function save(close: (said: string) => unknown) {
    await ask((client) => client.setTmdbKey({ key }));
    key = "";
    await tmdb.load();
    close(m.tmdb_saved());
  }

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
          <Form
            button={m.tmdb_save()}
            busy={m.tmdb_busy()}
            missing={m.tmdb_missing()}
            faults={{ conflict: "key", unprocessable_entity: "key" }}
            send={() => save(close)}
            oncancel={() => close()}
          >
            <Field
              name="key"
              label={m.tmdb_key()}
              hint={m.tmdb_key_hint()}
              type="password"
              autocomplete="off"
              bind:value={key}
            />
          </Form>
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
