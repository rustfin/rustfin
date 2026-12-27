<!-- A film while it plays, over the whole window, with the browser's own controls. -->
<script lang="ts">
  import type { PlaybackEnding, PlaybackPass } from "@rustfin/toolkit";
  import { onMount, tick, untrack } from "svelte";
  import { afterNavigate } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { Player } from "../films/player.ts";
  import { wall } from "../films/wall.svelte.ts";
  import { isTv } from "../layout.ts";
  import { refusalOf } from "../problem.ts";
  import { ask, Loaded } from "../session.svelte.ts";

  const id = page.params.id!;
  const why = $props.id();
  const film = new Loaded((options) => ask((client) => client.getTitle(id, options)));
  let name = $derived(
    (film.data ?? (film.problem ? undefined : wall.find(id)))?.name ?? m.films_title(),
  );

  let video: HTMLVideoElement;
  let player: Player;
  let playback = $state.raw<PlaybackPass>();
  let isReady = $state(false);
  let isPaused = $state(true);
  /** Why it doesn't play, and what the button does about it. */
  let stopped = $state.raw<{ message: string; button?: string; again?: () => unknown }>();
  let panel = $state<HTMLElement>();
  /** Someone did something a moment ago, so the way back is in sight, as the controls are. */
  let isAwake = $state(true);
  let sleep: ReturnType<typeof setTimeout> | undefined;
  /** Goes up when the playback is let go of. What was asked for before that must not start it again. */
  let turn = 0;
  let isAsking = false;
  /** The second it was at. A player that failed forgets it. */
  let at = 0;
  let triedAt = 0;

  /** Trying again changes nothing about these. */
  const HOPELESS = ["not_found", "file_broken", "ffmpeg_missing"];

  onMount(() => {
    player = new Player(video, (code) => void (code ? notNow(code) : goOn()));
    void start();
    wake();
    return () => {
      clearTimeout(sleep);
      player.close();
      end();
    };
  });

  /**
   * The film's page is one step back. Another one after this page would start the film again for whoever goes
   * back from there.
   */
  let isFromFilm = false;
  afterNavigate((come) => {
    const isBackwards = come.type === "popstate" && come.delta < 0;
    isFromFilm = come.from?.url.pathname === `/film/${id}` && !isBackwards;
  });

  function leave(event: MouseEvent) {
    if (!isFromFilm || event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    history.back();
  }

  function wake() {
    isAwake = true;
    clearTimeout(sleep);
    sleep = setTimeout(() => (isAwake = false), 3_000);
  }

  // They may not see it any more. The browser can have the rest of a small film already, and would go on.
  $effect(() => {
    if (film.problem?.code === "not_found") untrack(() => !stopped && void goOn());
  });

  /** Lets go of the playback session. Also while the tab closes. */
  function end() {
    turn += 1;
    isAsking = false;
    if (playback) giveBack(playback);
    playback = undefined;
  }

  /** So the server stops converting. */
  function giveBack({ id }: PlaybackPass) {
    void refusalOf(() => ask((client) => client.stopPlayback(id, { keepalive: true })));
  }

  /** Shows this in place of the film. */
  async function stop(message: string, button?: string, again?: () => unknown) {
    isReady = false;
    player.close();
    if (document.fullscreenElement) void document.exitFullscreen();
    stopped = { message, ...(button && again && { button, again }) };
    await tick();
    panel?.querySelector<HTMLElement>("button, a")?.focus();
  }

  async function open(pass: PlaybackPass, wasPaused = false) {
    playback = pass;
    isReady = false;
    stopped = undefined;
    try {
      if (await player.open(pass, at, wasPaused)) return;
      end();
      await stop(m.play_old_browser());
    } catch {
      end();
      // A browser can remember that a script didn't come, and after an update it has another address.
      await stop(m.play_failed(), m.try_again(), () => location.reload());
    }
  }

  async function start() {
    stopped = undefined;
    const mine = turn;
    const problem = await refusalOf(async () => {
      const pass = await ask((client) => client.startPlayback({ title_id: id }));
      if (mine !== turn) return giveBack(pass);
      await open(pass);
    });
    if (!problem || mine !== turn) return;
    if (HOPELESS.includes(problem.code)) await stop(problem.message);
    else await stop(problem.message, m.try_again(), start);
  }

  /** The player can't go on. Most often its pass has ended, and after a long pause it gets a new one by itself. */
  async function goOn() {
    if (!playback || isAsking) return;
    isAsking = true;
    const mine = turn;
    const { id, kind } = playback;
    const wasPaused = !stopped && player.isPaused;
    const problem = await refusalOf(async () => {
      const { ended } = await ask((client) => client.getPlayback(id));
      if (mine !== turn) return;
      if (ended === "silence" || ended === "time_limit") {
        const pass = await ask((client) => client.renewPass(id));
        return mine === turn ? open(pass, wasPaused) : giveBack(pass);
      }
      if (ended) return over(ended);
      // It works as far as the server knows, so once without a word: the connection was away for a moment.
      if (Date.now() - triedAt < 30_000) {
        const isUnclear = kind === "hls" && !player.hearsWhy;
        return stop(isUnclear ? m.play_failed_unclear() : m.play_failed(), m.try_again(), tryAgain);
      }
      triedAt = Date.now();
      await open(playback!, wasPaused);
    });
    if (mine !== turn) return;
    isAsking = false;
    if (!problem) return;
    // The server forgets a playback session after a week.
    if (problem.code === "not_found") await over();
    else await stop(problem.message, m.try_again(), goOn);
  }

  /** The server can't convert the next part right now. The pass still works. */
  const notNow = (code: string) =>
    stop(code === "disk_full" ? m.play_disk_full() : m.play_too_many(), m.try_again(), tryAgain);

  function tryAgain() {
    triedAt = 0;
    return goOn();
  }

  function over(ended?: PlaybackEnding) {
    if (ended === "access_lost") return stop(m.play_access_lost());
    if (ended === "film_gone") return stop(m.play_film_gone(), m.try_again(), goOn);
    if (ended === "disk_full") return stop(m.play_disk_full(), m.try_again(), start);
    if (ended === "conversion_failed")
      return stop(m.play_conversion_failed(), m.try_again(), start);
    const message = ended === "stopped_by_admin" ? m.play_stopped_by_admin() : m.play_over();
    return stop(message, m.play_start_again(), start);
  }

  /** From here on the keys are for the film, unless someone is at a button already. */
  function ready() {
    isReady = true;
    if (!isTv() && document.activeElement !== document.body) return;
    // Nobody asked for a frame around the film. The TV layout shows it all the same.
    video.focus({ preventScroll: true, focusVisible: false } as FocusOptions);
  }

  function remember() {
    if (isReady) at = video.currentTime;
  }

  function flip() {
    if (video.paused) void video.play().catch(() => {});
    else video.pause();
  }

  let wasPaused = false;
  /** Chrome does this by itself, also when it is told not to, and Safari doesn't. */
  function letGo({ key }: KeyboardEvent) {
    if (key === " ") setTimeout(() => video.paused === wasPaused && flip());
  }

  /** The same keys in every browser. */
  function press(event: KeyboardEvent) {
    const step = { ArrowLeft: -10, ArrowRight: 10 }[event.key];
    if (step) video.currentTime = Math.max(video.currentTime + step, 0);
    else if (event.key === "Enter") flip();
    else if (event.key === " ") wasPaused = video.paused;
    else return;
    event.preventDefault();
    // The arrow keys of the TV layout would go on to the next button.
    event.stopPropagation();
  }
</script>

<svelte:head><title>{name} - {m.app_name()}</title></svelte:head>
<svelte:window
  onpointermove={wake}
  onpointerdown={wake}
  onkeydown={wake}
  onpagehide={() => end()}
  onpageshow={({ persisted }) => persisted && void start()}
/>

<main class={{ isAsleep: !isAwake && !isPaused && !stopped }}>
  <h1 class="unseen">{name}</h1>
  <div class="bar" onfocusin={wake}>
    <a class="quiet" href="/film/{id}" data-sveltekit-replacestate onclick={leave}>
      {m.play_back()}
    </a>
    {#if playback?.reasons.length}
      <button class="quiet" type="button" popovertarget={why}>{m.play_why()}</button>
      <div class="why" id={why} popover="auto">
        <p>{m.play_why_text()}</p>
        <ul>
          {#each playback.reasons as { message }, i (i)}<li>{message}</li>{/each}
        </ul>
      </div>
    {/if}
  </div>
  <div class="screen">
    <!-- svelte-ignore a11y_media_has_caption (subtitles come with the next piece) -->
    <video
      bind:this={video}
      controls
      playsinline
      aria-label={name}
      hidden={!!stopped}
      onloadedmetadata={ready}
      ontimeupdate={remember}
      onseeking={remember}
      onemptied={() => (isReady = false)}
      onplay={() => (isPaused = false)}
      onpause={() => (isPaused = true)}
      onerror={() => void goOn()}
      onkeydown={press}
      onkeyup={letGo}
    ></video>
    {#if stopped}
      <div class="panel" bind:this={panel}>
        <p role="alert">{stopped.message}</p>
        {#if stopped.again}
          <button type="button" onclick={stopped.again}>{stopped.button}</button>
        {/if}
        <a class="quiet" href="/film/{id}" data-sveltekit-replacestate onclick={leave}>
          {m.play_leave()}
        </a>
      </div>
    {:else if !isReady}
      <div class="panel isWaiting">
        <p role="status">{playback?.kind === "hls" ? m.play_converting() : m.play_starting()}</p>
      </div>
    {/if}
  </div>
</main>

<style>
  main {
    position: fixed;
    inset: 0;
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    background: var(--rf-player);
  }

  /* A line of its own, because Safari has buttons in the corners of the film. */
  .bar {
    display: flex;
    gap: var(--rf-space-m);
    justify-content: space-between;
    padding: var(--rf-space-xs) var(--rf-edge-x);
    transition: opacity 0.2s;
  }

  .isAsleep {
    cursor: none;
  }

  .isAsleep .bar:not(:focus-within, :has(:popover-open)) {
    pointer-events: none;
    opacity: 0;
  }

  .screen {
    position: relative;
    display: grid;
    min-height: 0;
  }

  video {
    width: 100%;
    height: 100%;
    min-height: 0;
    background: var(--rf-player);
    --rf-focus-gap: calc(-1 * var(--rf-focus-width));
  }

  .panel {
    display: grid;
    gap: var(--rf-space-l);
    align-content: center;
    justify-self: center;
    width: min(100% - 2 * var(--rf-edge-x), var(--rf-form-width));
  }

  .panel .quiet {
    justify-self: start;
  }

  /* Above the middle, where browsers have a sign of their own that they wait, or a button that has to be pressed. */
  .isWaiting {
    position: absolute;
    top: 25%;
    text-align: center;
    pointer-events: none;
  }

  .why {
    position: fixed;
    inset: calc(var(--rf-target) + var(--rf-space-s)) var(--rf-edge-x) auto auto;
    width: min(100% - 2 * var(--rf-edge-x), var(--rf-form-width));
    padding: var(--rf-space-m);
    margin: 0;
    color: inherit;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
  }

  .why li {
    text-wrap: balance;
    margin-top: var(--rf-space-s);
    color: var(--rf-quiet);
  }
</style>
