<!-- A button, and the rows that open beside it: the menu of every page, and what can be done with one thing. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { afterNavigate } from "$app/navigation";

  type Props = {
    /** What the rows are about. Also the name of the button, unless that has words. */
    label: string;
    /** In place of three dots. */
    button?: Snippet;
    /** The rows lead to other pages. Otherwise each does something, and closes the menu. */
    isNav?: boolean;
    children: Snippet;
  };
  let { label, button, isNav = false, children }: Props = $props();

  const id = $props.id();
  let opener: HTMLElement;
  let rows: HTMLElement;
  let isOpen = $state(false);
  /** From the edges of the window, in pixels. */
  let spot = $state.raw<{ right: number; room: number; top?: number; bottom?: number }>();

  /** Of the window, when it was opened. */
  let width = 0;

  /** Below the button, wherever the page is scrolled to, or above it when there is little room below. */
  function place(event: ToggleEvent) {
    isOpen = event.newState === "open";
    if (!isOpen) return;
    const { top, bottom, right } = opener.getBoundingClientRect();
    const { clientWidth, clientHeight: height } = document.documentElement;
    width = clientWidth;
    const below = height - bottom;
    const isAbove = below < 200 && top > below;
    spot = {
      right: Math.max(width - right, 0),
      room: isAbove ? top : below,
      ...(isAbove ? { bottom: height - top } : { top: bottom }),
    };
  }

  // Its page can be the one that is there already. Not for a search that was typed a moment ago.
  afterNavigate(({ type }) => type !== "goto" && rows.hidePopover());

  /**
   * Its button is somewhere else when a phone is turned. Only then: the height also changes when the browser's own
   * bars hide, or the keyboard comes.
   */
  function follow() {
    if (document.documentElement.clientWidth !== width) rows.hidePopover();
  }

  /** For the keyboard and a remote: going on past the last one closes it, as a press beside it does. */
  function closeBehind({ relatedTarget }: FocusEvent) {
    // Its own button closes it by itself.
    if (!relatedTarget || relatedTarget === opener) return;
    if (!rows.contains(relatedTarget as Node)) rows.hidePopover();
  }
</script>

<svelte:window onresize={follow} />

<button
  class="second"
  type="button"
  popovertarget={id}
  aria-label={button ? undefined : label}
  bind:this={opener}
>
  {#if button}
    {@render button()}
  {:else}
    <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5.5v0m0 6.5v0m0 6.5v0" /></svg>
  {/if}
</button>
<svelte:element
  this={isNav ? "nav" : "div"}
  {id}
  bind:this={rows}
  popover="auto"
  role={isNav ? undefined : "group"}
  aria-label={label}
  style:top={spot?.top === undefined ? "auto" : `${spot.top}px`}
  style:bottom={spot?.bottom === undefined ? "auto" : `${spot.bottom}px`}
  style:--right="{spot?.right ?? 0}px"
  style:--room="{spot?.room ?? 0}px"
  onbeforetoggle={place}
  onfocusout={closeBehind}
  onclick={() => !isNav && rows.hidePopover()}
>
  {#if isOpen}{@render children()}{/if}
</svelte:element>

<style>
  button {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: var(--rf-space-s);
    /* Its words line up with the edge of the page. */
    padding-inline: var(--rf-space-m);
    margin-right: calc(-1 * var(--rf-space-m));
    white-space: nowrap;
    box-shadow: none;
  }

  svg {
    width: 1.5rem;
    height: 1.5rem;
    stroke: currentColor;
    stroke-width: 3.5;
    stroke-linecap: round;
  }

  [popover] {
    position: fixed;
    inset: auto;
    /* At its button, but not so far from the edge that it would begin beside the screen. */
    --from-right: max(
      min(var(--right), 100vw - 14rem - var(--rf-edge-x)),
      var(--rf-edge-x)
    );
    right: var(--from-right);
    width: max-content;
    /* With large text neither fits on a small phone: it is never wider than the screen, and scrolls. */
    min-width: min(14rem, 100vw - 2 * var(--rf-edge-x));
    max-width: calc(100vw - var(--from-right) - var(--rf-edge-x));
    max-height: calc(var(--room) - var(--rf-space-s));
    padding: var(--rf-space-s);
    margin: 0;
    overflow-y: auto;
    color: inherit;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
  }

  [popover] > :global(:is(a, button)) {
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: start;
    width: 100%;
    min-height: var(--rf-target);
    padding: var(--rf-space-s) var(--rf-space-m);
    font-weight: 400;
    color: inherit;
    text-align: start;
    text-decoration: none;
    background: none;
    border-radius: var(--rf-radius);
    --rf-focus-gap: 0px;
  }

  [popover] > :global(:is(a, button):is(:hover, :active)) {
    background: var(--rf-line);
  }

  [popover] > :global([aria-current]) {
    font-weight: 600;
    color: var(--rf-accent);
  }

  [popover] > :global(.danger) {
    color: var(--rf-error);
  }
</style>
