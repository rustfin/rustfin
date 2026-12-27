<!-- The form for the key for TMDb. What was typed goes with the form. -->
<script lang="ts">
  import { onDestroy } from "svelte";
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import { ask } from "../session.svelte.ts";

  type Props = { onsaved: () => Promise<void>; close: (said?: string) => unknown };
  let { onsaved, close }: Props = $props();

  let key = $state("");
  let isGone = false;
  onDestroy(() => (isGone = true));

  async function send() {
    await ask((client) => client.setTmdbKey({ key }));
    await onsaved();
    // It was closed in the meantime, and may be open again for another key.
    if (!isGone) close(m.tmdb_saved());
  }
</script>

<Form
  button={m.tmdb_save()}
  busy={m.tmdb_busy()}
  missing={m.tmdb_missing()}
  faults={{ conflict: "key", unprocessable_entity: "key" }}
  {send}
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
