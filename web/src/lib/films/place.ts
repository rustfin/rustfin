// Tells the server where someone is in a film: one report at a time, and after it only the last one that came meanwhile.
import { background, type PlaybackPass } from "@rustfin/toolkit";
import { refusalOf } from "../problem.ts";
import { ask } from "../session.svelte.ts";
import { started } from "./started.svelte.ts";

/** The server takes nothing nearer to the last place than this many milliseconds for another one. */
const STEP = 1_000;

/** It takes whole numbers only. */
const milliseconds = (seconds: number) => Math.max(Math.round(seconds * 1000), 0);

/** The places of one playback session. */
export class Places {
  readonly #id: string;
  #last: number;
  #next: number | undefined;
  #sending: Promise<void> | undefined;

  constructor({ id, start_ms }: PlaybackPass) {
    this.#id = id;
    this.#last = start_ms;
  }

  /** Done when the server has it, or a later one, or couldn't be reached. */
  save(seconds: number) {
    this.#next = milliseconds(seconds);
    return (this.#sending ??= this.#send());
  }

  async #send() {
    // It must not end before `#sending` has it, or that would keep what is over.
    await undefined;
    while (this.#next !== undefined) {
      const position_ms = this.#next;
      this.#next = undefined;
      if (Math.abs(position_ms - this.#last) < STEP) continue;
      const problem = await refusalOf(() =>
        ask((client) => client.savePosition(this.#id, { position_ms })),
      );
      if (!problem) this.#last = position_ms;
    }
    this.#sending = undefined;
  }

  /** Lets go of the playback session, so that the server stops converting. Also while the tab closes. */
  async stop(seconds?: number) {
    this.#next = undefined;
    const place = seconds === undefined ? {} : { position_ms: milliseconds(seconds) };
    const problem = await refusalOf(() =>
      ask((client) => client.stopPlayback(this.#id, place, { keepalive: true })),
    );
    if (problem) return;
    started.saved += 1;
    void started.load(background);
  }
}
