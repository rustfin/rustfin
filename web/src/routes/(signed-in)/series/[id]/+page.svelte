<!-- Shows the screen +page.ts names. A new one for another series: it only knows the one it began with. -->
<script lang="ts">
  let { data, params } = $props();
</script>

{#key params.id}<data.Screen />{/key}
