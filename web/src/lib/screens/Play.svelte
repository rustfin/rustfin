<!-- A film while it plays, over the whole window, with the browser's own controls. -->
<script lang="ts">
  import { background, type PlaybackEnding, type PlaybackPass } from "@rustfin/toolkit";
  import { onMount, tick, untrack } from "svelte";
  import { afterNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { m } from "#messages";
  import { goBack } from "../films/back.ts";
  import { Places } from "../films/place.ts";
  import { isApple, Player } from "../films/player.ts";
  import { Subtitles } from "../films/subtitles.ts";
  import Tracks from "../films/Tracks.svelte";
  import { inOrder } from "../films/tracks.ts";
  import { wall } from "../films/wall.svelte.ts";
  import { isTv } from "../layout.ts";
  import { refusalOf } from "../problem.ts";
  import { ask, Loaded, session } from "../session.svelte.ts";

  const id = page.params.id!;
  const why = $props.id();
  const choices = `${why}-choices`;
  const film = new Loaded((options) => ask((client) => client.getTitle(id, options)));
  let name = $derived(
    (film.data ?? (film.problem ? undefined : wall.find(id)))?.name ?? m.films_title(),
  );

  let video: HTMLVideoElement;
  let player: Player;
  let subtitles: Subtitles;
  let playback = $state.raw<PlaybackPass>();
  /** Of that playback session. */
  let places: Places;
  let isReady = $state(false);
  let isPaused = $state(true);
  /** Why it doesn't play, and what the button does about it. */
  let stopped = $state.raw<{ message: string; button?: string; again?: () => unknown }>();
  let panel = $state<HTMLElement>();
  let bar: HTMLElement;
  /** Someone did something a moment ago, so the way back is in sight, as the controls are. */
  let isAwake = $state(true);
  let sleep: ReturnType<typeof setTimeout> | undefined;
  /** Goes up when the playback is let go of. What was asked for before that must not start it again. */
  let turn = 0;
  let isAsking = false;
  /** The second it is at, or begins at. A player that failed forgets it. None: where the server says. */
  let at: number | undefined;
  /** The player is there, so that what it says counts. Before that it can still say 0. */
  let isThere = false;
  /** It was there since this playback session began. */
  let wasThere = false;
  /** When the server was told last. */
  let savedAt = 0;
  let triedAt = 0;
  let fromStart = page.url.searchParams.get("from") === "start";

  /** The sound that someone chose, until it is heard. */
  let nextSound = $state<number>();
  /** The ID of the subtitles that are shown. */
  let subtitle = $state<string | null>(null);
  /** Someone chose them in this film, also with another sound. */
  let isChosen = false;
  let trackProblem = $state("");
  let hasChoice = $derived(
    !!playback &&
      (playback.sounds.length > 1 ||
        playback.subtitles.length > 0 ||
        playback.has_picture_subtitles),
  );
  /** One after the other, so that the last one stays. */
  let keeping = Promise.resolve<unknown>(undefined);

  /** Trying again changes nothing about these. */
  const HOPELESS = ["not_found", "file_broken", "ffmpeg_missing"];

  onMount(() => {
    player = new Player(video, (code) => void (code ? notNow(code) : goOn()));
    subtitles = new Subtitles(video, showSubtitles, () => void refused());
    void start();
    wake();
    return () => {
      clearTimeout(sleep);
      end();
      subtitles.close();
      player.close();
    };
  });

  /**
   * The film's page or the wall is one step back. Another one after this page would start the film again for whoever
   * goes back from there.
   */
  let before = $state<string>();
  afterNavigate((come) => {
    const from = come.from?.url.pathname;
    // Only its own address got shorter: see below.
    if (from === page.url.pathname) return;
    const isBackwards = come.type === "popstate" && come.delta < 0;
    before = [`/film/${id}`, "/"].find((path) => path === from && !isBackwards);
    // Asked for once: whoever loads the page again goes on where they are.
    if (fromStart) void goto(page.url.pathname, { replace: true, reset: false });
  });

  const leave = (event: MouseEvent) => before && goBack(event);

  function wake() {
    isAwake = true;
    clearTimeout(sleep);
    sleep = setTimeout(() => (isAwake = false), 3_000);
  }

  // They may not see it any more. The browser can have the rest of a small film already, and would go on.
  $effect(() => {
    if (!film.problem) return;
    if (film.problem.code === "not_found") return untrack(() => void (stopped || goOn()));
    // Until that is known.
    const again = setTimeout(() => void film.load(background), 5_000);
    return () => clearTimeout(again);
  });

  /** Lets go of the playback session. Also while the tab closes. */
  function end() {
    remember();
    turn += 1;
    isAsking = isThere = false;
    if (playback) void places.stop(wasThere ? at : undefined);
    playback = nextSound = undefined;
  }

  /** What nobody waits for any more. */
  const giveBack = (pass: PlaybackPass) => void new Places(pass).stop();

  /** Goes on with a new playback session. */
  function take(pass: PlaybackPass) {
    places = new Places(pass);
    wasThere = false;
    at ??= pass.start_ms / 1000;
    const isOffered = subtitle === null || pass.subtitles.some(({ id }) => id === subtitle);
    if (!isChosen || !isOffered) subtitle = pass.subtitle ?? null;
  }

  /** Shows this in place of the film. */
  async function stop(message: string, button?: string, again?: () => unknown) {
    isReady = isThere = false;
    subtitles.close();
    player.close();
    if (document.fullscreenElement) void document.exitFullscreen();
    stopped = { message, ...(button && again && { button, again }) };
    await tick();
    panel?.querySelector<HTMLElement>("button, a")?.focus();
  }

  async function open(pass: PlaybackPass, wasPaused = false) {
    playback = { ...pass, subtitles: inOrder(pass.subtitles) };
    isReady = isThere = false;
    stopped = undefined;
    subtitles.open(playback, subtitle);
    try {
      if (await player.open(pass, at ?? 0, wasPaused)) return;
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
      const sound = playback?.sound;
      const pass = await ask((client) =>
        client.startPlayback({ title_id: id, from_start: fromStart, ...(sound != null && { sound }) }),
      );
      if (mine !== turn) return giveBack(pass);
      fromStart = false;
      take(pass);
      await open(pass);
    });
    if (!problem || mine !== turn) return;
    // The film has another file by now, without the sound that was heard.
    if (problem.code === "unprocessable_entity") playback = undefined;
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
      const { ended, refused } = await ask((client) => client.getPlayback(id));
      if (mine !== turn) return;
      if (ended === "silence" || ended === "time_limit") {
        const pass = await ask((client) => client.renewPass(id));
        return mine === turn ? open(pass, wasPaused) : giveBack(pass);
      }
      if (ended) return over(ended);
      // Safari's own player never says so.
      if (refused) return notNow(refused);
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
    else await stop(problem.message, m.try_again(), tryAgain);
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
    if (ended === "film_gone") return stop(m.play_film_gone(), m.try_again(), tryAgain);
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
    // They are choosing a sound.
    if (!bar.querySelector(":popover-open")) focusFilm();
  }

  /** Nobody asked for a frame around it. The TV layout shows it all the same. */
  const focusFilm = () =>
    video.focus({ preventScroll: true, focusVisible: false } as FocusOptions);

  function remember() {
    // A converted film says 0 until its first part is there.
    if (isReady && !video.seeking && video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA)
      isThere = wasThere = true;
    if (isThere) at = video.currentTime;
  }

  /** Tells the server, so that this person can carry on here on any device. */
  function save() {
    remember();
    if (!isThere || !playback) return;
    savedAt = Date.now();
    return places.save(at!);
  }

  function follow() {
    remember();
    if (!video.paused && Date.now() - savedAt >= 10_000) void save();
  }

  function jumped() {
    void save();
    subtitles.jumped();
  }

  const keep = (name: "sound" | "subtitle", language: string | null) => {
    const whose = session.me?.account?.id;
    keeping = keeping.then(() => {
      if (session.me?.account?.id !== whose) return;
      // Without it the choice still counts for this film.
      return refusalOf(() =>
        ask((client) => client.changeMySettings({ [`playback.${name}_language`]: language })),
      );
    });
  };

  async function chooseSound(index: number) {
    const old = playback;
    if (!old) return;
    const mine = turn;
    nextSound = index;
    trackProblem = "";
    if (index === old.sound) {
      nextSound = undefined;
      return;
    }
    const isWanted = () => mine === turn && nextSound === index;
    const problem = await refusalOf(async () => {
      // First: the new playback session doesn't count what is saved elsewhere after it began.
      await save();
      if (!isWanted()) return;
      const pass = await ask((client) => client.startPlayback({ title_id: id, sound: index }));
      if (!isWanted()) return giveBack(pass);
      remember();
      const wasPaused = !stopped && player.isPaused;
      void places.stop();
      // Whatever is asked about the old one doesn't count any more.
      turn += 1;
      isAsking = false;
      nextSound = undefined;
      take(pass);
      const language = pass.sounds.find((sound) => sound.index === index)?.language;
      if (language) keep("sound", language);
      await open(pass, wasPaused);
    });
    if (!problem || !isWanted()) return;
    nextSound = undefined;
    trackProblem = problem.message;
  }

  /** Someone chose them, here or in the browser's own menu. */
  function showSubtitles(chosen: string | null) {
    subtitle = chosen;
    isChosen = true;
    trackProblem = "";
    const track = playback?.subtitles.find(({ id }) => id === chosen);
    // Whoever chose forced ones wants no full ones in the next film. The server shows forced ones by itself.
    if (!track || track.is_forced) keep("subtitle", null);
    else if (track.language) keep("subtitle", track.language);
  }

  /** The server doesn't send the subtitles: its pass has ended, or it can't read them. */
  async function refused() {
    if (!playback) return;
    const [mine, { id }] = [turn, playback];
    let ended: PlaybackEnding | null | undefined;
    const problem = await refusalOf(
      async () => ({ ended } = await ask((client) => client.getPlayback(id))),
    );
    if (mine !== turn) return;
    if (ended || problem?.code === "not_found") return goOn();
    if (!problem) trackProblem = m.tracks_unreadable();
  }

  function flip() {
    if (video.paused) void video.play().catch(() => {});
    else video.pause();
  }

  function switchFullscreen() {
    if (document.fullscreenElement) void document.exitFullscreen();
    // Not every browser has it, and one can refuse.
    else void video.requestFullscreen?.().catch(() => {});
  }

  /**
   * Someone went on to the player's own buttons, which have their own keys. To the page the film has the focus
   * then too, but only the film itself is shown with it.
   */
  let isAtButton = false;

  /**
   * The same keys in every browser, before the player sees them: Chrome's own would do its part too, and jump
   * twice.
   */
  function press(event: KeyboardEvent) {
    if (event.target !== video || event.ctrlKey || event.metaKey || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === "tab") isAtButton = true;
    else if (video.matches(":focus-visible")) isAtButton = false;
    if (isAtButton && !"fm".includes(key)) return;
    const step = { arrowleft: -10, arrowright: 10 }[key];
    const act = {
      enter: flip,
      " ": flip,
      f: switchFullscreen,
      m: () => (video.muted = !video.muted),
      // The bar is over the film, so nothing is above it for the arrow keys. Elsewhere this is for the sound.
      ...(isTv() && { arrowup: () => bar.querySelector("a")?.focus() }),
    }[key];
    if (!step && !act) return;
    event.preventDefault();
    // Nor the arrow keys of the TV layout, which would go on to the next button.
    event.stopPropagation();
    if (event.type === "keyup") return;
    if (step) video.currentTime = Math.max(video.currentTime + step, 0);
    else if (!event.repeat) act?.();
  }

  /**
   * While something is open over the film, a press beside it closes that and does nothing else: a film that is paused
   * stays paused. Firefox's player hears a press also when the page stops it, so something has to be in between.
   */
  let isCovered = $state(false);

  function cover({ newState }: ToggleEvent) {
    // It is told twice, and the second time only after the click that closed it.
    isCovered = newState === "open" || !!bar.querySelector(":popover-open");
  }

  function uncover() {
    isCovered = false;
    focusFilm();
  }

  function leaveBar(event: KeyboardEvent) {
    // Below a button is also what it opened.
    if (!isTv() || event.key !== "ArrowDown" || bar.querySelector(":popover-open")) return;
    event.preventDefault();
    event.stopPropagation();
    video.focus();
  }
</script>

<svelte:head><title>{name} - {m.app_name()}</title></svelte:head>
<svelte:window
  onpointermove={wake}
  onpointerdown={wake}
  onkeydowncapture={wake}
  onpagehide={() => end()}
  onpageshow={({ persisted }) => {
    if (!persisted) return;
    // They may have gone on elsewhere since.
    at = undefined;
    void start();
  }}
/>

<main class={{ isAsleep: !isAwake && !isPaused && !stopped, isApple }}>
  <h1 class="unseen">{name}</h1>
  <!-- When it can't play, the way back is with what is said about that. -->
  <div
    class="bar"
    role="presentation"
    bind:this={bar}
    hidden={!!stopped}
    onfocusin={wake}
    onkeydown={leaveBar}
    onbeforetogglecapture={cover}
    ontogglecapture={cover}
  >
    {@render back()}
    {#if playback && hasChoice}
      <button class="quiet" type="button" popovertarget={choices}>{m.play_tracks()}</button>
      <div class="opened" id={choices} popover="auto" role="group" aria-label={m.play_tracks()}>
        <Tracks
          {playback}
          sound={nextSound ?? playback.sound}
          isChanging={nextSound !== undefined}
          {subtitle}
          problem={trackProblem}
          onsound={(index) => void chooseSound(index)}
          onsubtitle={(chosen) => {
            showSubtitles(chosen);
            subtitles.choose(chosen);
          }}
        />
      </div>
    {/if}
    {#if playback?.reasons.length}
      <button class="quiet" type="button" popovertarget={why}>{m.play_why()}</button>
      <div class="opened why" id={why} popover="auto">
        <p>{m.play_why_text()}</p>
        <ul>
          {#each playback.reasons as { message }, i (i)}<li>{message}</li>{/each}
        </ul>
      </div>
    {/if}
  </div>
  <div class="screen" role="presentation" onkeydowncapture={press} onkeyupcapture={press}>
    <!-- svelte-ignore a11y_media_has_caption (subtitles.ts adds those that the film has) -->
    <video
      bind:this={video}
      controls
      playsinline
      aria-label={name}
      hidden={!!stopped}
      onfocus={() => (isAtButton = false)}
      onpointerdown={() => (isAtButton = false)}
      onloadedmetadata={ready}
      onloadeddata={() => subtitles.start(at ?? 0)}
      ontimeupdate={follow}
      onseeking={remember}
      onseeked={jumped}
      onended={() => void save()}
      onemptied={() => (isReady = isThere = false)}
      onplay={() => (isPaused = false)}
      onpause={() => {
        isPaused = true;
        void save();
      }}
      onerror={() => void goOn()}
    ></video>
    {#if isCovered && !stopped}
      <div class="cover" role="presentation" onclick={uncover}></div>
    {/if}
    {#if stopped}
      <div class="panel" bind:this={panel}>
        <p role="alert">{stopped.message}</p>
        {#if stopped.again}
          <button type="button" onclick={stopped.again}>{stopped.button}</button>
        {/if}
        {@render back()}
      </div>
    {:else if !isReady}
      <div class="panel isWaiting">
        <p role="status">{playback?.kind === "hls" ? m.play_converting() : m.play_starting()}</p>
      </div>
    {/if}
  </div>
</main>

{#snippet back()}
  <a class="quiet" href={before ?? `/film/${id}`} data-sveltekit-replacestate onclick={leave}>{m.play_back()}</a>
{/snippet}

<style>
  main {
    position: fixed;
    inset: 0;
    display: grid;
    background: var(--rf-player);
  }

  /* Over the film, which has the whole window. Beside its buttons a press is still one on the film. */
  .bar:not([hidden]) {
    position: absolute;
    inset: 0 0 auto;
    z-index: 1;
    display: flex;
    flex-wrap: wrap;
    gap: var(--rf-space-s) var(--rf-space-m);
    padding: var(--rf-space-s) var(--rf-edge-x);
    pointer-events: none;
    transition: opacity 0.2s;
  }

  .bar a.quiet {
    margin-right: auto;
  }

  .isApple .bar {
    justify-content: center;

    a.quiet {
      margin-right: 0;
    }
  }

  /* Dark behind the words, or they would be lost on a bright film. */
  .bar .quiet {
    padding-inline: var(--rf-space-m);
    margin-inline: 0;
    pointer-events: auto;
    background: var(--rf-backdrop);
    border-radius: var(--rf-radius-button);
  }

  .isAsleep {
    cursor: none;
  }

  .isAsleep .bar:not(:focus-within, :has(:popover-open)) {
    opacity: 0;

    .quiet {
      pointer-events: none;
    }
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

  .cover {
    position: absolute;
    inset: 0;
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

  .opened {
    position: fixed;
    inset: calc(var(--rf-target) + 2 * var(--rf-space-s)) var(--rf-edge-x) auto auto;
    width: min(100% - 2 * var(--rf-edge-x), var(--rf-form-width));
    max-height: calc(100% - var(--rf-target) - 3 * var(--rf-space-s));
    padding: var(--rf-space-m);
    margin: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    color: inherit;
    pointer-events: auto;
    background: var(--rf-raised);
    border: 1px solid var(--rf-field-edge);
    border-radius: var(--rf-radius);
  }

  .why li {
    text-wrap: pretty;
    margin-top: var(--rf-space-s);
    color: var(--rf-quiet);
  }
</style>
