<!-- The bar of every signed-in page: the name, which leads home, what the page puts beside it, and the menu. -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { wall } from "./films/wall.svelte.ts";
  import { WHAT, whatOf } from "./films/words.ts";
  import Menu from "./Menu.svelte";
  import { refusalOf } from "./problem.ts";
  import { session, signOut } from "./session.svelte.ts";

  type Props = {
    /** Keeps the bar in sight. On a phone without the name, which has a line of its own there. */
    isSticky?: boolean;
    /** What an admin has to look at on the page of the libraries. */
    note?: string;
    children?: Snippet;
  };
  let { isSticky = false, note = "", children }: Props = $props();

  let isAdmin = $derived(session.me?.account?.role === "admin");
  let problem = $state("");
  const isHere = (path: string) => (page.url.pathname === path ? "page" : undefined);

  async function leave() {
    problem = "";
    problem = (await refusalOf(signOut))?.message ?? "";
  }
</script>

<header class={{ isSticky }}>
  <a class="name" href="/">{m.app_name()}</a>
  {#if children}<div class="beside">{@render children()}</div>{/if}
  <Menu label={m.menu()} isNav>
    {#snippet button()}
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M4 12h16M4 17h16" /></svg>
      {m.menu()}
      {#if note}<span class="dot"></span><span class="unseen">{m.menu_note()}</span>{/if}
    {/snippet}
    <a href="/" aria-current={isHere("/")}>{WHAT[wall.kinds ? whatOf(wall.kinds) : "both"]()}</a>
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
  </Menu>
</header>

<style>
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--rf-space-s) var(--rf-space-m);
    padding: var(--rf-space-s) var(--rf-edge-x);
    margin: calc(-1 * var(--rf-edge-y)) calc(-1 * var(--rf-edge-x)) 0;
    background: var(--rf-bg);
  }

  .name {
    display: flex;
    flex: none;
    align-items: center;
    min-height: var(--rf-target);
    font-family: var(--rf-font-title);
    font-size: var(--rf-size-brand);
    font-weight: 900;
    line-height: 1;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    text-decoration: none;
    white-space: nowrap;
  }

  .beside {
    margin-right: auto;
  }

  /* On a phone the name goes away with the page. The search and the menu stay. */
  .isSticky {
    position: sticky;
    top: calc(-1 * (var(--rf-target) + var(--rf-space-s)));
    z-index: 1;
  }

  .isSticky .name {
    flex-basis: 100%;
  }

  .isSticky .beside {
    flex: 1 1 8rem;
    margin-right: 0;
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

  .note {
    font-size: var(--rf-size-small);
    font-weight: 400;
    color: var(--rf-accent);
  }

  .error:not(:empty) {
    padding: var(--rf-space-s) var(--rf-space-m);
  }

  @media (min-width: 40rem) {
    .isSticky {
      top: 0;
      flex-wrap: nowrap;
    }

    .isSticky .name {
      flex-basis: auto;
    }

    .isSticky .beside {
      flex: 0 1 26rem;
      min-width: 0;
    }
  }
</style>
