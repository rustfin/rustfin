// The films someone started, for the row above the wall. It outlives the screen, so that the row is there at once.
import type { background, StartedTitle } from "@rustfin/toolkit";
import { refusalOf } from "../problem.ts";
import { ask, forgetWithThem } from "../session.svelte.ts";

class Started {
  /** The last one watched is the first. None: nobody knows yet. */
  titles = $state.raw<StartedTitle[]>();
  /** Goes up when a place was saved of a film that someone has left. */
  saved = $state(0);
  #turn = 0;
  #answered = 0;
  #loading: Promise<void> | undefined;

  forget() {
    // Also the answers that are on their way.
    this.#answered = ++this.#turn;
    this.titles = this.#loading = undefined;
  }

  /** Until they are known for the first time, or can't be. */
  get isComing() {
    return this.titles ? undefined : this.#loading;
  }

  load(options?: typeof background) {
    return (this.#loading = this.#load(options));
  }

  async #load(options?: typeof background) {
    const turn = ++this.#turn;
    let titles: StartedTitle[] | undefined;
    await refusalOf(async () => (titles = await ask((client) => client.listStarted(options))));
    // A slow answer from before a change must not bring back what is gone.
    if (turn < this.#answered) return;
    if (titles) this.#answered = turn;
    // Without an answer the wall is there all the same, and says itself what is wrong.
    this.titles = titles ?? this.titles ?? [];
  }

  find = (id: string) => this.titles?.find(({ title }) => title.id === id);
}

export const started = new Started();
forgetWithThem(() => started.forget());
