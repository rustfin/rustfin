// Gives a film to the browser's own player: the file, or a converted film as HLS.
import type { ApiError, PlaybackPass } from "@rustfin/toolkit";
import type Hls from "hls.js";

/** Its player has buttons in the upper corners of the film. */
export const isApple = navigator.vendor.startsWith("Apple");

/**
 * Safari, and every browser on an iPhone, plays HLS by itself, with less battery and in the player people know.
 * Chrome also says that it can, so its answer alone isn't enough.
 */
const playsHls = (video: HTMLVideoElement) =>
  isApple && !!video.canPlayType("application/vnd.apple.mpegurl");

/** The code in the server's refusal of a part, which hls.js only has as bytes. */
function codeIn(answer: unknown) {
  try {
    const { response } = answer as { response: ArrayBuffer };
    return (JSON.parse(new TextDecoder().decode(response)) as ApiError).error;
  } catch {
    // The most likely one. Nothing was wrong with the film a moment ago.
    return "too_many_conversions";
  }
}

export class Player {
  readonly #video: HTMLVideoElement;
  readonly #onfailure: (code?: string) => void;
  readonly #onblocked: () => void;
  #hls: Hls | undefined;
  #turn = 0;
  /** It plays as soon as it can. */
  #willPlay = false;

  /**
   * `onfailure` hears when it can't go on. With the server's code when that says what is in the way now, while
   * the pass still works. The browser's own player only has its `error`. `onblocked` hears that the browser wants
   * a press before it plays.
   */
  constructor(video: HTMLVideoElement, onfailure: (code?: string) => void, onblocked: () => void) {
    this.#video = video;
    this.#onfailure = onfailure;
    this.#onblocked = onblocked;
  }

  /** Someone paused it, and not only that it hasn't started yet. */
  get isPaused() {
    return !this.#willPlay && this.#video.paused;
  }

  /** It hears why the server refused a part. The browser's own player doesn't. */
  get hearsWhy() {
    return !!this.#hls;
  }

  /** Plays what this pass opens, from this second on. False: this browser can't. Throws when its script didn't come. */
  async open({ kind, address }: PlaybackPass, at: number, isPaused = false) {
    const isByItself = kind === "file" || playsHls(this.#video);
    // What is there stays until this takes its place: without anything an iPhone would leave its full screen.
    if (isByItself) this.#letGo();
    else this.close();
    const turn = this.#turn;
    this.#willPlay = !isPaused;
    if (isByItself) {
      // At once would be too early for Safari: it only knows its length after this.
      this.#video.addEventListener(
        "loadedmetadata",
        () => at && turn === this.#turn && (this.#video.currentTime = at),
        { once: true },
      );
      this.#video.src = address;
      // At once, because an iPhone loads nothing more before that.
      this.#play();
    } else {
      // Large, and only for this page.
      const scripts = await Promise.all([
        import("hls.js/light"),
        import("hls.js/dist/hls.worker.js?url"),
      ]).catch((problem) => {
        if (turn === this.#turn) throw problem;
      });
      if (!scripts || turn !== this.#turn) return true;
      const [{ default: Hls }, { default: workerPath }] = scripts;
      if (!Hls.isSupported()) return false;
      this.#hls = new Hls({
        // From the server, because the page policy allows no worker made on the page.
        workerPath,
        startPosition: at,
        backBufferLength: 60,
        // The server answers a part once it is converted, and gives up after 20 seconds itself.
        fragLoadPolicy: {
          default: {
            maxTimeToFirstByteMs: 25_000,
            maxLoadTimeMs: 120_000,
            timeoutRetry: { maxNumRetry: 2, retryDelayMs: 0, maxRetryDelayMs: 0 },
            errorRetry: { maxNumRetry: 4, retryDelayMs: 1_000, maxRetryDelayMs: 8_000 },
          },
        },
      });
      this.#hls.on(Hls.Events.ERROR, (_, { fatal, response, networkDetails }) => {
        if (response?.code === 409) this.#onfailure(codeIn(networkDetails));
        // Its address has ended. hls.js would still ask for 15 seconds before it gives up.
        else if (fatal || response?.code === 404) this.#onfailure();
      });
      // Only once it can: before that WebKit often hangs.
      this.#video.addEventListener("canplay", () => turn === this.#turn && this.#play(), {
        once: true,
      });
      // To a place in the first part it goes only once that part is there, and then WebKit often hangs.
      this.#hls.on(Hls.Events.LEVEL_LOADED, (_, { details }) => {
        if (at && at < (details.fragments[0]?.end ?? 0))
          this.#video.addEventListener("loadedmetadata", () => (this.#video.currentTime = at), { once: true });
      });
      this.#hls.loadSource(address);
      this.#hls.attachMedia(this.#video);
    }
    return true;
  }

  #play() {
    // The browser's own button is there for a press.
    if (this.#willPlay)
      this.#video.play().catch(({ name }) => name === "NotAllowedError" && this.#onblocked());
    this.#willPlay = false;
  }

  #letGo() {
    // Also what is still loading.
    this.#turn += 1;
    this.#hls?.destroy();
    this.#hls = undefined;
  }

  close() {
    this.#letGo();
    // Or it would go on loading.
    if (this.#video.hasAttribute("src")) {
      this.#video.removeAttribute("src");
      this.#video.load();
    }
  }
}
