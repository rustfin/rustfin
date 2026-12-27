// Gives a film to the browser's own player: the file, or a converted film as HLS.
import type { PlaybackPass } from "@rustfin/toolkit";
import type Hls from "hls.js";

/**
 * Safari, and every browser on an iPhone, plays HLS by itself, with less battery and in the player people know.
 * Chrome also says that it can, so its answer alone isn't enough.
 */
const playsHls = (video: HTMLVideoElement) =>
  navigator.vendor.startsWith("Apple") && !!video.canPlayType("application/vnd.apple.mpegurl");

export class Player {
  readonly #video: HTMLVideoElement;
  readonly #onfailure: () => void;
  #hls: Hls | undefined;
  #turn = 0;

  /** `onfailure` hears when it can't go on, also when that is the browser's `error`. */
  constructor(video: HTMLVideoElement, onfailure: () => void) {
    this.#video = video;
    this.#onfailure = onfailure;
  }

  /** Plays what this pass opens, from this second on. False: this browser can't. */
  async open({ kind, address }: PlaybackPass, at: number, isPaused = false) {
    const turn = ++this.#turn;
    this.close();
    if (kind === "file" || playsHls(this.#video)) {
      // At once would be too early for Safari: it only knows its length after this.
      this.#video.addEventListener("loadedmetadata", () => at && (this.#video.currentTime = at), {
        once: true,
      });
      this.#video.src = address;
    } else {
      // Large, and only for this page.
      const [{ default: Hls }, { default: workerPath }] = await Promise.all([
        import("hls.js/light"),
        import("hls.js/dist/hls.worker.js?url"),
      ]);
      if (turn !== this.#turn) return true;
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
      this.#hls.on(Hls.Events.ERROR, (_, { fatal }) => fatal && this.#onfailure());
      this.#hls.loadSource(address);
      this.#hls.attachMedia(this.#video);
    }
    // A browser may want a press first. Its own button is there for that.
    if (!isPaused) this.#video.play().catch(() => {});
    return true;
  }

  close() {
    this.#hls?.destroy();
    this.#hls = undefined;
    // Or it would go on loading.
    if (this.#video.hasAttribute("src")) {
      this.#video.removeAttribute("src");
      this.#video.load();
    }
  }
}
