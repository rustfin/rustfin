// Marks an episode, a season or a series as watched or not, and what shows that loads again.
import { refusalOf } from "../problem.ts";
import { ask, progressChanged } from "../session.svelte.ts";
import { started } from "./started.svelte.ts";

/** Returns why the server refused, or nothing. */
export async function mark(id: string, is_watched: boolean) {
  const problem = await refusalOf(() => ask((client) => client.setWatched(id, { is_watched })));
  if (!problem) {
    progressChanged();
    void started.load();
  }
  return problem?.message ?? "";
}
