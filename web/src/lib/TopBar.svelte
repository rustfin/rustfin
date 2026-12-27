<!-- The bar of every signed-in page: the name, which leads home, what the page puts beside it, and the menu. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { refusalOf } from "./problem.ts";
  import { session, signOut } from "./session.svelte.ts";

  type Props = {
    /** Keeps the bar in sight. On a phone only what is beside the name, which has a line of its own there. */
    isSticky?: boolean;
    /** What an admin has to look at on the page of the libraries. */
    note?: string;
    children?: Snippet;
  };
  let { isSticky = false, note = "", children }: Props = $props();

  const id = $props.id();
  let isAdmin = $derived(session.me?.account?.role === "admin");
  let menu: HTMLElement;
  let isOpen = $state(false);
  let problem = $state("");
  const isHere = (path: string) => (page.url.pathname === path ? "page" : undefined);

  async function leave() {
    problem = "";
    problem = (await refusalOf(signOut))?.message ?? "";
  }

  /** For the keyboard and a remote: going on past the last one closes it, as a press beside it does. */
  function closeBehind({ relatedTarget }: FocusEvent) {
    if (relatedTarget && !menu.contains(relatedTarget as Node)) menu.hidePopover();
  }
</script>

<header class={{ isSticky }}>
  <a class="name" href="/">{m.app_name()}</a>
  {#if children}<div class={{ beside: true, isSticky }}>{@render children()}</div>{/if}
  <button class="second" type="button" popovertarget={id}>
    <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M4 12h16M4 17h16" /></svg>
    {m.menu()}
    {#if note}<span class="dot"></span><span class="unseen">{m.menu_note()}</span>{/if}
  </button>
  <nav
    {id}
    bind:this={menu}
    popover="auto"
    aria-label={m.menu()}
    onbeforetoggle={(event) => (isOpen = event.newState === "open")}
    onfocusout={closeBehind}
  >
    {#if isOpen}
      <a href="/" aria-current={isHere("/")}>{m.films_title()}</a>
      {#if isAdmin}
        <a href="/libraries" aria-current={isHere("/libraries")}>
          {m.libraries_title()}
          {#if note}<span class="note">{note}</span>{/if}
        </a>
      {/if}
      <a href="/account" aria-current={isHere("/account")}>{m.account_title()}</a>
      <a href="/about" aria-current={isHere("/about")}>{m.about_title()}</a>
      <button type="button" onclick={leave}>{m.sign_out()}</button>
      <p class="error" role="alert">{problem}</p>
    {/if}
  </nav>
</header>

<style>
  header {
    --height: calc(var(--rf-target) + 2 * var(--rf-space-s));

    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0 var(--rf-space-m);
    padding: var(--rf-space-s) var(--rf-edge-x);
    margin: calc(-1 * var(--rf-edge-y)) calc(-1 * var(--rf-edge-x)) 0;
    background: var(--rf-bg);
  }

  /* On a phone the first line goes away with the page, and the second one stays. */
  header.isSticky {
    position: sticky;
    top: calc(-1 * var(--height));
    z-index: 1;
  }

  .name {
    display: flex;
    align-items: center;
    min-height: var(--rf-target);
    font-family: var(--rf-font-title);
    font-size: var(--rf-size-brand);
    font-weight: 900;
    line-height: 1;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    text-decoration: none;
  }

  .beside.isSticky {
    flex-basis: 100%;
    order: 1;
    padding-block: var(--rf-space-s);
    margin-bottom: calc(-1 * var(--rf-space-s));
  }

  .beside:not(.isSticky) {
    margin-right: auto;
  }

  [popovertarget] {
    display: inline-flex;
    align-items: center;
    gap: var(--rf-space-s);
    padding-inline: var(--rf-space-m);
    margin-right: calc(-1 * var(--rf-space-m));
    box-shadow: none;
  }

  svg {
    width: 1.5rem;
    height: 1.5rem;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
  }

  .dot {
    width: 0.625rem;
    height: 0.625rem;
    background: var(--rf-accent);
    border-radius: var(--rf-radius-button);
  }

  nav {
    position: fixed;
    inset: var(--height) var(--rf-edge-x) auto auto;
    width: max-content;
    /* With large text neither fits on a small phone: it is never wider than the screen, and scrolls. */
    min-width: min(14rem, 100vw - 2 * var(--rf-edge-x));
    max-width: calc(100vw - 2 * var(--rf-edge-x));
    max-height: calc(100vh - var(--height) - var(--rf-space-s));
    max-height: calc(100svh - var(--height) - var(--rf-space-s));
    overflow-y: auto;
    padding: var(--rf-space-s);
    margin: 0;
    color: inherit;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
  }

  nav a,
  nav button {
    display: flex;
    flex-direction: column;
    justify-content: center;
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

  nav button {
    align-items: start;
  }

  nav a:hover,
  nav button:hover {
    background: var(--rf-line);
  }

  nav [aria-current] {
    color: var(--rf-accent);
  }

  .note {
    font-size: var(--rf-size-small);
    color: var(--rf-accent);
  }

  .error:not(:empty) {
    padding: var(--rf-space-s) var(--rf-space-m);
  }

  @media (min-width: 40rem) {
    header.isSticky {
      top: 0;
      flex-wrap: nowrap;
    }

    .beside.isSticky {
      flex: 0 1 26rem;
      order: 0;
      padding-block: 0;
      margin-bottom: 0;
    }
  }
</style>
