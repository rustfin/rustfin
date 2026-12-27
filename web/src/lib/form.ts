// What a form tells the fields inside it, and closing one when its answer is there.
import { createContext, onDestroy } from "svelte";

export const [getForm, setForm] = createContext<{
  /** The name of the field to correct. None when the fault isn't in what was typed. */
  readonly wrong: string | undefined;
  /** What is wrong with that field. It says so itself. */
  readonly error: string;
}>();

/**
 * For a form that closes once the server said yes: `close` then does nothing when someone closed it in the
 * meantime, because it may be open again for something else. Call this while the component starts.
 */
export function ifStillOpen<Said extends unknown[]>(close: (...said: Said) => unknown) {
  let isGone = false;
  onDestroy(() => (isGone = true));
  return async (...said: Said) => {
    if (!isGone) await close(...said);
  };
}
