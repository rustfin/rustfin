<!-- Shown for an address that isn't there, and when a page can't load. -->
<script lang="ts">
  import { invalidateAll } from "$app/navigation";
  import { page } from "$app/state";
  import Frame from "#lib/Frame.svelte";
  import { m } from "#messages";

  let missing = $derived(page.status === 404);

  // Mostly a server that is away for a moment: the page comes by itself once it is back.
  $effect(() => {
    if (missing) return;
    const timer = setInterval(invalidateAll, 5_000);
    return () => clearInterval(timer);
  });
</script>

<Frame title={missing ? m.error_not_found_title() : m.error_title()}>
  <p>{missing ? m.error_not_found_text() : m.error_text()}</p>
  <a class="quiet" href="/">{m.error_home()}</a>
</Frame>

<style>
  a {
    margin-top: var(--rf-space-s);
  }
</style>
