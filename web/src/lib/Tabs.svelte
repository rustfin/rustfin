<!-- A few names in a line, one of them open: films or series, and the seasons of a series. Each is an address. -->
<script lang="ts">
  type Props = {
    label: string;
    tabs: { name: string; address: string; isOpen: boolean }[];
  };
  let { label, tabs }: Props = $props();

  let line: HTMLElement;

  $effect(() => {
    void tabs;
    const open = line.querySelector("[aria-current]");
    if (!open) return;
    // Only the line moves, and not the page.
    const [at, all] = [open.getBoundingClientRect(), line.getBoundingClientRect()];
    if (at.left < all.left || at.right > all.right)
      line.scrollLeft += at.left - all.left - (all.width - at.width) / 2;
  });

  /** Firefox leaves one that is partly in sight as it is. */
  function reveal(tab: HTMLElement) {
    if (tab.matches(":focus-visible")) tab.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
</script>

<!-- In place of the one before: nobody wants to go back through all that they looked at. -->
<nav aria-label={label} bind:this={line} data-sveltekit-replacestate data-sveltekit-reset="false">
  {#each tabs as { name, address, isOpen } (address)}
    <a
      href={address}
      aria-current={isOpen ? "true" : undefined}
      onfocus={({ currentTarget }) => reveal(currentTarget)}
    >
      {name}
    </a>
  {/each}
</nav>

<style>
  nav {
    /* Room for the frame around the one with the focus, which would be cut off here. */
    --frame: calc(var(--rf-focus-width) + var(--rf-focus-gap));

    display: flex;
    gap: var(--rf-space-l);
    padding: var(--frame) var(--rf-edge-x);
    /* To the edges of the window, so that it shows that it goes on. */
    margin-inline: calc(-1 * var(--rf-edge-x));
    overflow-x: auto;
    overscroll-behavior-x: contain;
    scroll-padding-inline: var(--rf-edge-x);
    scrollbar-width: thin;
  }

  a {
    display: flex;
    flex: none;
    align-items: center;
    min-height: var(--rf-target);
    font-size: var(--rf-size-heading);
    font-weight: 600;
    color: var(--rf-quiet);
    text-decoration: none;
    white-space: nowrap;
  }

  a:hover {
    color: inherit;
  }

  a[aria-current] {
    color: var(--rf-text);
    box-shadow: inset 0 calc(-1 * var(--rf-focus-width)) var(--rf-accent);
  }
</style>
