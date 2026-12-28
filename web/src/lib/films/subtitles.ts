// The subtitles of a film in the browser's player: a text track for each, filled piece by piece with the lines that
// the server sends. The text only ever goes into a `VTTCue`, never into the page.
import type { PlaybackPass, Subtitle } from "@rustfin/toolkit";
import { wordsOf } from "./tracks.ts";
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
    const words = wordsOf(subtitles);
    this.#offered = new Map(
      subtitles.map((subtitle, i) => [subtitle.id, this.#track(subtitle, words[i]!.label)]),
    );
  }

  /** Another film or episode plays in the same player from now on. Its subtitles can have the same names. */
  forget() {
    this.close();
    for (const track of this.#tracks.values()) {
      // The lines of one that is off can't be reached.
      track.mode = "hidden";
      for (const cue of [...track.cues!]) track.removeCue(cue);
      track.mode = "disabled";
    }
  }

  #track({ is_for_deaf, language }: Subtitle, label: string) {
    const key = JSON.stringify([is_for_deaf, language, label]);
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
    // A browser can be a little beside the place that it was sent to.
    if (at < this.#from - 0.1 || at > this.#to + 1) this.#show(at);
  }

  close() {
    this.#isOpen = false;
    this.#loading?.abort();
    this.#loading = undefined;
  }

  /** What this track is, or which of ours is the same: that has the number of its stream, or else its language. */
  #idOf(track: TextTrack) {
    const offered = [...this.#offered];
    const found = offered.find(([, ours]) => ours === track);
    if (found) return found[0];
    const ours = [...this.#tracks.values()];
    // An iPhone has each of them twice, the second time for its forced lines alone. It can switch that on by itself.
    const others = [...this.#video.textTracks].filter(
      (other) => !ours.includes(other) && (other.kind as string) !== "forced",
    );
    if (!others.includes(track)) return;
    const inFile = offered.map(([id]) => id).filter((id) => /^\d{1,4}$/.test(id));
    if (inFile.length === others.length)
      return inFile.sort((a, b) => Number(a) - Number(b))[others.indexOf(track)];
    const base = ({ language }: TextTrack) => language.split("-")[0];
    return offered.find(([, ours]) => base(ours) === base(track))?.[0];
  }

  /** Someone may have used the browser's own menu. Our own changes are heard here too. */
  #look() {
    if (!this.#isOpen) return;
    const showing = [...this.#video.textTracks].filter(({ mode }) => mode === "showing");
    const ids = showing.flatMap((track) => this.#idOf(track) ?? []);
    // Safari also has those that are in the film's own file, by itself. The page can't tell what they show, so one of
    // ours takes their place.
    const ours = [...this.#tracks.values()];
    const hasOther = showing.some((track) => !ours.includes(track));
    if (!hasOther && (ids.length === 1 ? ids[0] === this.#chosen : !ids.length && this.#chosen === null))
      return;
    // A menu can leave the ones before on for a moment.
    const id = ids.find((id) => id !== this.#chosen) ?? (hasOther ? this.#chosen : null);
    const isNew = id !== this.#chosen;
    this.choose(id);
    if (isNew) this.#onpick(id);
  }

  #show(at: number) {
    this.#loading?.abort();
    this.#loading = undefined;
    const track = this.#chosen === null ? undefined : this.#offered.get(this.#chosen);
    for (const other of this.#video.textTracks) other.mode = other === track ? "showing" : "disabled";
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
    const reader = new VttReader(({ start, end, text }) => {
      if (isFirst) for (const cue of [...track.cues!]) track.removeCue(cue);
      isFirst = false;
      track.addCue(new VTTCue(start, end, text));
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
    this.#to = Infinity;
  }
}
