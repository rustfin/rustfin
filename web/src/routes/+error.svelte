<!-- Shown for an address that isn't there, and when a page can't load. -->
<script lang="ts">
  import { page } from "$app/state";
  import Frame from "#lib/Frame.svelte";
  import { m } from "#messages";

  let missing = $derived(page.status === 404);
</script>

<Frame title={missing ? m.error_not_found_title() : m.error_title()}>
  <p>{missing ? m.error_not_found_text() : m.error_text()}</p>
  <a class="quiet" href="/">{m.error_home()}</a>
</Frame>
