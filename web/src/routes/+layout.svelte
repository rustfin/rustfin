<!-- Around every screen: the styles, and the arrow keys of the TV layout. -->
<script lang="ts">
  import "#lib/theme.css";
  import "#lib/base.css";
  import { afterNavigate } from "$app/navigation";
  import { isTv } from "#lib/layout.ts";

  let { children } = $props();

  afterNavigate(async () => {
    if (isTv()) (await import("#lib/tv.ts")).focusFirst();
  });
</script>

{@render children()}
