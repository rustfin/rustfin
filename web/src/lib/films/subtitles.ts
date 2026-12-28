// The subtitles of a film in the browser's player: a text track for each, filled piece by piece with the lines that
// the server sends. The text only ever goes into a `VTTCue`, never into the page.
import type { PlaybackPass, Subtitle } from "@rustfin/toolkit";
import { labelOf } from "./tracks.ts";
import { VttReader } from "./vtt.ts";

const FIRST_WAIT = 1_000;
const LONGEST_WAIT = 30_000;

/** The server has no such subtitles, or the pass has ended. Asking again doesn't help. */
class Refused extends Error {}

export class Subtitles {
  readonly #video: HTMLVideoElement;
  readonly #onpick: (id: string | null) => void;
  readonly #onrefusal: () => void;
  /** By what the browser's menu says. A track that a page adds can't be taken away again. */
  readonly #tracks = new Map<string, TextTrack>();
  /** Those of the film that is open, by ID. */
  #offered = new Map<string, TextTrack>();
  #address = "";
  #chosen: string | null = null;
  /** The film is loaded. Until then Safari switches tracks off by itself. */
  #isOpen = false;
  #loading: AbortController | undefined;
  /** What is there of the chosen ones, in seconds: from where they were asked for to the last line that came. */
  #from = 0;
  #to = 0;

  /**
   * `onpick` hears what someone chose in the browser's own menu, and `onrefusal` that the server doesn't send the
   * chosen ones.
   */
  constructor(video: HTMLVideoElement, onpick: (id: string | null) => void, onrefusal: () => void) {
    this.#video = video;
    this.#onpick = onpick;
    this.#onrefusal = onrefusal;
    video.textTracks.addEventListener("change", () => this.#look());
  }

  /** Before the player opens this pass. */
  open({ address, subtitles }: PlaybackPass, chosen: string | null) {
    this.close();
    this.#address = address;
    this.#chosen = chosen;
    this.#offered = new Map(subtitles.map((subtitle) => [subtitle.id, this.#track(subtitle)]));
  }

  #track(subtitle: Subtitle) {
    const { id, is_for_deaf, language } = subtitle;
    const label = labelOf(subtitle);
    const key = JSON.stringify([id, is_for_deaf, language, label]);
    let track = this.#tracks.get(key);
    if (!track) {
      track = this.#video.addTextTrack(is_for_deaf ? "captions" : "subtitles", label, language ?? "");
      track.mode = "disabled";
      this.#tracks.set(key, track);
    }
    return track;
  }

  /** Once the film is loaded. */
  start(at: number) {
    this.#isOpen = true;
    this.#show(at);
  }

  choose(id: string | null) {
    this.#chosen = id;
    if (this.#isOpen) this.#show(this.#video.currentTime);
  }

  /** After a jump. */
  jumped() {
    const at = this.#video.currentTime;
    if (!this.#isOpen || this.#chosen === null) return;
    if (at < this.#from - 1 || at > this.#to + 1) this.#show(at);
  }

  close() {
    this.#isOpen = false;
    this.#loading?.abort();
    this.#loading = undefined;
  }

  /** Someone may have used the browser's own menu. Our own changes are heard here too. */
  #look() {
    if (!this.#isOpen) return;
    const showing = [...this.#offered].filter(([, { mode }]) => mode === "showing");
    const ids = showing.map(([id]) => id);
    if (ids.length === 1 ? ids[0] === this.#chosen : !ids.length && this.#chosen === null) return;
    // A menu can leave the ones before on for a moment.
    const id = ids.find((id) => id !== this.#chosen) ?? null;
    this.choose(id);
    this.#onpick(id);
  }

  #show(at: number) {
    this.#loading?.abort();
    this.#loading = undefined;
    const track = this.#chosen === null ? undefined : this.#offered.get(this.#chosen);
    for (const other of this.#tracks.values()) other.mode = other === track ? "showing" : "disabled";
    if (!track) return;
    this.#loading = new AbortController();
    void this.#load(track, at, this.#loading.signal);
  }

  /** Until all of them are there, also when the connection breaks. */
  async #load(track: TextTrack, at: number, signal: AbortSignal) {
    let wait = FIRST_WAIT;
    while (true) {
      try {
        await this.#read(track, at, signal, () => (wait = FIRST_WAIT));
        return;
      } catch (problem) {
        if (signal.aborted) return;
        if (problem instanceof Refused) return this.#onrefusal();
      }
      await new Promise((resolve) => setTimeout(resolve, wait));
      if (signal.aborted) return;
      wait = Math.min(2 * wait, LONGEST_WAIT);
      at = this.#video.currentTime;
    }
  }

  async #read(track: TextTrack, at: number, signal: AbortSignal, oncame: () => void) {
    this.#from = this.#to = at;
    const name = `subtitles/${encodeURIComponent(this.#chosen!)}.vtt?from=${Math.floor(at * 1000)}`;
    const answer = await fetch(this.#address.replace(/[^/]*$/, name), { signal });
    if (answer.status === 404) throw new Refused();
    if (!answer.ok || !answer.body) throw new Error("not now");
    // What was there stays until its place is taken: the same line can have a slightly different time now.
    let isFirst = true;
    let last: VTTCue;
    const reader = new VttReader(({ start, end, text }, isNew) => {
      if (isFirst) for (const cue of [...track.cues!]) track.removeCue(cue);
      isFirst = false;
      if (isNew) track.addCue((last = new VTTCue(start, end, text)));
      else last.text = text;
      this.#to = Math.max(this.#to, start);
    });
    const pieces = answer.body.getReader();
    const decoder = new TextDecoder();
    while (true) {
      const { done, value } = await pieces.read();
      if (signal.aborted) return;
      if (done) break;
      reader.read(decoder.decode(value, { stream: true }));
      oncame();
    }
    // A last line can come without its end.
    reader.read(`${decoder.decode()}\n`);
    this.#to = Infinity;
  }
}
