// Where setup stands, for the set-up page and the page that restores a backup.
import type { SetupStatus } from "@rustfin/toolkit";
import { Problem } from "../problem.ts";
import { ask, Loaded } from "../session.svelte.ts";

/** Longer than any answer takes. Without it a browser waits for minutes when the server went away. */
const ANSWERS_WITHIN = 10_000;

export class Setup extends Loaded<SetupStatus> {
  constructor() {
    super(() =>
      ask((client) => client.getSetup({ signal: AbortSignal.timeout(ANSWERS_WITHIN) })),
    );
  }

  /**
   * Sends something. When someone else was first, or this visitor isn't let in any more, the page then
   * says which. So does a restore that got no answer or took too long, but that the server may be at.
   */
  async use<T>(work: () => Promise<T>) {
    try {
      return await work();
    } catch (problem) {
      const mayHaveChanged = ["conflict", "forbidden", "no_answer", "service_unavailable"];
      if (problem instanceof Problem && mayHaveChanged.includes(problem.code)) await this.load();
      throw problem;
    }
  }
}
