<!-- A line about what goes on, in sight wherever the page is scrolled to. Nothing moves when it comes and goes. -->
<script lang="ts">
  let { text }: { text: string } = $props();
</script>

<p role="status">{text}</p>

<style>
  p:not(:empty) {
    position: fixed;
    inset: auto var(--rf-edge-x) var(--rf-edge-y);
    z-index: 2;
    width: fit-content;
    padding: var(--rf-space-s) var(--rf-space-m);
    margin-inline: auto;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
  }
</style>
