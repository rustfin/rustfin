<!-- The start page: what someone started, the wall of all films or series, and the field to search it. -->
<script lang="ts">
  import { background, type LibraryDetails } from "@rustfin/toolkit";
  import { tick, untrack } from "svelte";
  import { innerHeight } from "svelte/reactivity/window";
  import { afterNavigate, beforeNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { started } from "../films/started.svelte.ts";
  import Tile from "../films/Tile.svelte";
  import { wall } from "../films/wall.svelte.ts";
  import { WHAT, whatOf } from "../films/words.ts";
  import Frame from "../Frame.svelte";
  import { isTv } from "../layout.ts";
  import AddLibrary from "../libraries/AddLibrary.svelte";
  import Moving from "../Moving.svelte";
  import Notice from "../Notice.svelte";
  import { ask, Loaded, session } from "../session.svelte.ts";
  import Tabs from "../Tabs.svelte";
  import TopBar from "../TopBar.svelte";
  import TryAgain from "../TryAgain.svelte";

  /** The search is in the address, so it is still there on the way back. */
  const asked = () => page.url.searchParams.get("search") ?? "";
  /** So is which of the two they look at. Whoever has only one of them sees that. */
  const askedKind = (): "film" | "series" =>
    page.url.searchParams.get("kind") === "series" ? "series" : "film";
  let text = $state(asked());
  let field = $state<HTMLInputElement>();
  let typing: ReturnType<typeof setTimeout> | undefined;

  let me = $derived(session.me?.account);
  const libraries = new Loaded<LibraryDetails[] | undefined>(
    async (options) =>
      me?.role === "admin" ? ask((client) => client.listLibraryDetails(options)) : undefined,
    "libraries_changed",
  );
  let looks = $derived(libraries.data?.flatMap(({ looking }) => looking ?? []) ?? []);
  let looking = $derived(
    looks.length > 0
      ? m.films_looking({ count: looks.reduce((sum, look) => sum + look.done, 0) })
      : "",
  );
  let isLeftOut = $derived(
    libraries.data?.some(({ folders }) => folders.some(({ state }) => state !== "ready")),
  );

  // Also when someone comes back from a film.
  let options: typeof background | undefined;
  $effect(() => {
    void [session.titlesVersion, session.progressVersion];
    if (!me) return;
    untrack(() => void started.load(options));
    options = background;
  });

  $effect(() => {
    const [search, kind, version] = [asked(), askedKind(), session.titlesVersion] as const;
    if (me) untrack(() => wall.open(search, kind, version, started.isComing));
  });

  /** What they have, or will have once the server has looked through the libraries. */
  let what = $derived.by(() => {
    if (wall.kinds?.length) return whatOf(wall.kinds);
    const libraryKinds = libraries.data?.map(({ kind }) => (kind === "series" ? kind : "film"));
    return whatOf(libraryKinds?.length ? libraryKinds : [askedKind()]);
  });
  let hasTabs = $derived(what === "both" && !!wall.kind);
  let heading = $derived(WHAT[wall.search ? what : whatOf([wall.kind ?? askedKind()])]());

  const rowName = $props.id();
  let row = $derived((!asked() && !wall.search && started.titles) || []);

  function type() {
    clearTimeout(typing);
    typing = setTimeout(find, 250);
  }

  function find() {
    clearTimeout(typing);
    const search = text.trim();
    if (search === asked()) return;
    scrollTo(0, 0);
    const wanted = new URLSearchParams(page.url.search);
    if (search) wanted.set("search", search);
    else wanted.delete("search");
    // In place of the one before: nobody wants to go back letter by letter.
    void goto(wanted.size ? `/?${wanted}` : "/", { replace: true, reset: false });
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    find();
    // So the keyboard goes, which covers half of what was found.
    if (matchMedia("(pointer: coarse)").matches) field?.blur();
  }

  function clear() {
    text = "";
    find();
    field?.focus();
  }

  // What was typed a moment ago must not lead back here from the page that someone goes to.
  beforeNavigate(() => clearTimeout(typing));
  $effect(() => () => clearTimeout(typing));

  // Only the rows around what is in sight are on the page, or 10,000 films would make a phone stutter.
  let list = $state<HTMLElement>();
  let top = $state(0);
  let columns = $derived(wall.columns || 1);
  /** Two rows of still tiles at the end stand for what isn't loaded yet. */
  let rows = $derived(
    Math.ceil(wall.titles.length / columns) + (wall.next && !wall.problem ? 2 : 0),
  );
  const rowAt = (y: number) => (wall.rowHeight ? (y - top) / wall.rowHeight : 0);
  let screen = $derived(innerHeight.current ?? 0);
  let scrolled = $state(window.scrollY);
  let first = $derived(
    Math.min(Math.max(Math.floor(rowAt(scrolled - screen)), 0), Math.max(rows - 1, 0)),
  );
  let last = $derived(
    // Before anything was measured: enough for every screen's first row.
    wall.rowHeight ? Math.min(Math.ceil(rowAt(scrolled + 2 * screen)), rows) : 24,
  );
  let shown = $derived(wall.titles.slice(first * columns, last * columns));
  let still = $derived(
    wall.next && !wall.problem
      ? Math.max(last * columns - Math.max(wall.titles.length, first * columns), 0)
      : 0,
  );

  function measure() {
    const tile = list?.firstElementChild;
    if (!list || !tile) return;
    const { gridTemplateColumns, rowGap } = getComputedStyle(list);
    const before = { columns: wall.columns, rowHeight: wall.rowHeight, top };
    top = list.getBoundingClientRect().top + window.scrollY;
    wall.columns = gridTemplateColumns.split(" ").length;
    wall.rowHeight = tile.getBoundingClientRect().height + parseFloat(rowGap);
    if (before.columns !== wall.columns || before.rowHeight !== wall.rowHeight) void goBack();
    // The row above them came or went. What is in sight stays where it is.
    else if (before.top && wall.place) scrollBy(0, top - before.top);
  }

  $effect(() => {
    void [wall.titles, row, hasTabs];
    untrack(measure);
  });

  // A frame later, because what it changes is what is being watched.
  $effect(() => {
    if (!list) return;
    const watching = new ResizeObserver(() => requestAnimationFrame(measure));
    watching.observe(list);
    return () => watching.disconnect();
  });

  $effect(() => {
    if (last * columns >= wall.titles.length) untrack(() => wall.more());
  });

  // Not as an effect: that would also run before the page is back where it was.
  function scroll() {
    scrolled = window.scrollY;
    if (!list || !wall.rowHeight) return;
    const row = Math.max(Math.floor(rowAt(scrolled)), 0);
    const title = wall.titles[row * columns];
    wall.place =
      title && scrolled > 0
        ? { id: title.id, past: scrolled - top - row * wall.rowHeight }
        : undefined;
  }

  // The first film in sight stays where it is when others come before it.
  let before: typeof wall.titles = [];
  $effect(() => {
    const titles = wall.titles;
    const id = wall.place?.id;
    const at = titles.findIndex((title) => title.id === id);
    const was = before.findIndex((title) => title.id === id);
    before = titles;
    if (at < 0 || was < 0) return;
    untrack(() => {
      const moved = Math.floor(at / columns) - Math.floor(was / columns);
      if (moved) scrollBy(0, moved * wall.rowHeight);
    });
  });

  /** Puts the first film that was in sight where it was. */
  async function goBack() {
    const { place } = wall;
    const at = wall.titles.findIndex((title) => title.id === place?.id);
    if (!place || at < 0) return;
    await tick();
    scrollTo(0, top + Math.floor(at / columns) * wall.rowHeight + place.past);
    // Without waiting to be told, or the rows there would come a moment later.
    scrolled = window.scrollY;
  }

  afterNavigate(async ({ from, to }) => {
    text = asked();
    if (from?.url.pathname === to?.url.pathname) return;
    await goBack();
    await tick();
    const { opened } = wall;
    wall.opened = undefined;
    if (opened) focus(`[href="${CSS.escape(opened)}"]`);
  });

  const focus = (which: string) =>
    reveal(document.querySelector<HTMLElement>(`main li ${which}`));

  function reveal(tile: HTMLElement | null) {
    tile?.focus({ preventScroll: true });
    const list = tile?.closest("section ul");
    if (!tile || !list) return;
    // Only the row moves, and not the page.
    const [at, all] = [tile.getBoundingClientRect(), list.getBoundingClientRect()];
    if (at.left < all.left || at.right > all.right)
      list.scrollLeft += at.left - all.left - (all.width - at.width) / 2;
  }

  // A tile that moves in the row loses the focus: on the way back from a film, its tile goes to the front.
  $effect.pre(() => {
    void row;
    const tile = document.activeElement;
    if (!(tile instanceof HTMLElement) || !tile.matches("main section li a")) return;
    void tick().then(() => {
      if (tile.isConnected) reveal(tile);
      // That film was seen to its end.
      else focus("a");
    });
  });

  // On a TV a film is what people come for, not the name at the top.
  let isStarted = false;
  $effect(() => {
    if (isStarted || !wall.titles.length || !isTv()) return;
    isStarted = true;
    if (!asked() && !document.activeElement?.closest("li, input")) focus("a");
  });

  let isEmpty = $derived(wall.next === null && wall.titles.length === 0);
  let empty = $derived.by(() => {
    if (!isEmpty || wall.problem) return;
    if (wall.search) {
      return { title: m.films_none(), text: m.films_none_text({ search: wall.search, what }) };
    }
    if (me?.role !== "admin") return { title: m.films_nothing({ what }), text: m.films_nothing_text() };
    if (!libraries.data) return libraries.problem && { problem: libraries.problem };
    if (looking) return { title: m.films_looking_title({ what }), text: looking, isMoving: true };
    if (libraries.data.length) {
      const text = isLeftOut ? m.films_left_out() : m.films_not_found({ what });
      return { title: m.films_nothing({ what }), text, link: m.films_go_libraries() };
    }
    return { title: m.films_start(), text: m.films_start_text(), isNew: true };
  });

  let isAdding = $state(false);

  /** What is in it comes in here. But without a key they have no posters, and the page that asks for one is another. */
  async function added() {
    // A phone moves the page up for its keyboard, and leaves it there.
    scrollTo(0, 0);
    const { has_key } = await ask((client) => client.getTmdb());
    if (!has_key) await goto("/libraries");
  }
</script>

<svelte:window onscroll={scroll} />

<Frame title={heading} isFull>
  {#snippet bar()}
    <TopBar isSticky note={isLeftOut ? m.libraries_note() : ""}>
      <form role="search" onsubmit={submit}>
        <input
          type="search"
          name="search"
          placeholder={m.films_search({ what: wall.kinds ? what : "both" })}
          aria-label={m.films_search({ what: wall.kinds ? what : "both" })}
          autocomplete="off"
          autocapitalize="none"
          spellcheck="false"
          enterkeyhint="search"
          bind:this={field}
          bind:value={text}
          oninput={type}
        />
        {#if text}
          <button type="button" aria-label={m.films_search_clear()} onclick={clear}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m7 7 10 10M17 7 7 17" /></svg>
          </button>
        {/if}
      </form>
    </TopBar>
  {/snippet}
  {#if !me}
    <!-- Nobody is picked, or for the moment it takes to go to the sign-in page. -->
    <div class="empty">
      <h1>{heading}</h1>
      {#if session.me?.household}
        <p>{m.account_who_household({ name: session.me.household.name })}</p>
      {/if}
    </div>
  {:else if empty?.problem}
    {@render failed(empty.problem.message, () => libraries.load())}
  {:else if empty}
    <div class="empty">
      <h1>{empty.title}</h1>
      <p role="status">{empty.text}</p>
      {#if empty.isMoving}<Moving />{/if}
      {#if empty.link}<a class="button" href="/libraries">{empty.link}</a>{/if}
      {#if empty.isNew}
        <button type="button" onclick={() => (isAdding = true)}>{m.library_add()}</button>
      {/if}
      {#if wall.search}<a class="quiet" href="/">{m.films_all({ what })}</a>{/if}
    </div>
  {:else if wall.problem && wall.titles.length === 0}
    {@render failed(wall.problem.message, () => wall.again())}
  {:else}
    <h1 class="unseen">{heading}</h1>
    <p class="unseen" role="status">
      {wall.search && wall.next === null ? m.films_count({ count: wall.titles.length, what }) : ""}
    </p>
    <!-- Safari takes a list without marks for no list. -->
    {#if row.length}
      <section aria-labelledby={rowName}>
        <h2 id={rowName}>{m.films_continue()}</h2>
        <!-- svelte-ignore a11y_no_redundant_roles -->
        <ul class="row" role="list">
          <!-- A series stays the same tile when its next episode takes the place of the one before. -->
          {#each row as progress, i (progress.title.in_series?.series_id ?? progress.title.id)}
            <Tile
              title={progress.title}
              {progress}
              isFirst={i < 8}
              onopen={(address) => (wall.opened = address)}
            />
          {/each}
        </ul>
      </section>
    {/if}
    {#if hasTabs}
      <div class="tabs">
        <Tabs
          label={m.films_kinds()}
          tabs={(["film", "series"] as const).map((kind) => ({
            name: WHAT[kind](),
            address: `/?kind=${kind}`,
            isOpen: wall.kind === kind,
          }))}
        />
      </div>
    {:else if row.length}
      <h2>{m.films_everything({ what })}</h2>
    {/if}
    <!-- svelte-ignore a11y_no_redundant_roles -->
    <ul
      class="wall"
      role="list"
      aria-busy={wall.next === undefined}
      bind:this={list}
      style:height={wall.rowHeight && wall.next !== undefined
        ? `calc(${rows * wall.rowHeight}px - var(--gap))` : undefined}
      style:padding-top="{first * wall.rowHeight}px"
    >
      {#each shown as title, i (title.id)}
        <Tile
          {title}
          place={first * columns + i + 1}
          count={wall.next === null ? wall.titles.length : -1}
          isFirst={first * columns + i < 2 * columns}
          onopen={(address) => (wall.opened = address)}
        />
      {/each}
      {#each { length: wall.next === undefined ? 24 : still } as _, i (i)}
        <li class="still" aria-hidden="true"></li>
      {/each}
    </ul>
    {#if wall.problem}
      <div class="more"><TryAgain message={wall.problem.message} again={() => wall.again()} /></div>
    {/if}
    {#if !session.isLost}<Notice text={looking} />{/if}
  {/if}
</Frame>

{#if me?.role === "admin"}
  <AddLibrary bind:isOpen={isAdding} isFirst onsaved={() => libraries.load()} onadded={added} />
{/if}

{#snippet failed(message: string, again: () => Promise<void>)}
  <div class="empty">
    <h1>{m.films_problem({ what })}</h1>
    <TryAgain {message} {again} />
  </div>
{/snippet}

<style>
  section {
    gap: var(--rf-space-s);
    margin-top: var(--rf-space-m);
    overflow-anchor: none;
  }

  .tabs {
    margin-top: var(--rf-space-m);
    overflow-anchor: none;
  }

  h2:not(section > *) {
    margin-top: var(--rf-space-l);
    overflow-anchor: none;
  }

  .row {
    /* Room for the frame around the one with the focus, which would be cut off here. */
    --frame: calc(var(--rf-focus-width) + var(--rf-focus-gap));

    display: grid;
    grid-auto-columns: calc(1.15 * var(--rf-poster-width));
    grid-auto-flow: column;
    gap: var(--rf-space-m);
    justify-content: start;
    padding: var(--frame) var(--rf-edge-x);
    /* To the edges of the window, so that it shows that it goes on. */
    margin-inline: calc(-1 * var(--rf-edge-x));
    overflow-x: auto;
    overscroll-behavior-x: contain;
    scroll-padding-inline: var(--rf-edge-x);
    scrollbar-width: thin;
  }

  .wall {
    --gap: var(--rf-space-l);

    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(var(--rf-poster-width), 1fr));
    gap: var(--gap) var(--rf-space-m);
    align-content: start;
    margin-top: var(--rf-space-s);
    /* The page moves by itself when films come before the ones in sight. */
    overflow-anchor: none;
  }

  .still::before {
    display: block;
    aspect-ratio: 2 / 3;
    content: "";
    background: var(--rf-raised);
    border-radius: var(--rf-radius);
  }

  .still::after {
    display: block;
    height: calc(4.5 * var(--rf-size-small) + var(--rf-space-s));
    content: "";
  }

  form {
    position: relative;
  }

  input {
    padding-right: var(--rf-target);
    border-radius: var(--rf-radius-button);
  }

  /* Not every browser has one, so all get the same. */
  input::-webkit-search-cancel-button {
    display: none;
  }

  form button {
    position: absolute;
    inset: 0 0 0 auto;
    display: grid;
    place-items: center;
    width: var(--rf-target);
    min-height: 0;
    padding: 0;
    color: var(--rf-quiet);
    background: none;
    border: 0;
  }

  svg {
    width: 1.25rem;
    height: 1.25rem;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
  }

  input::placeholder {
    color: var(--rf-quiet);
    opacity: 1;
  }

  .empty {
    display: grid;
    gap: var(--rf-space-l);
    justify-items: start;
    max-width: var(--rf-form-width);
    margin: var(--rf-space-xl) auto;
  }

  .empty > :global(div) {
    width: 100%;
  }

  .more {
    max-width: var(--rf-form-width);
    margin: var(--rf-space-l) auto;
  }
</style>
