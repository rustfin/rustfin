// What a form tells the fields inside it.
import { createContext } from "svelte";

export const [getForm, setForm] = createContext<{
  /** The name of the field to correct. None when the fault isn't in what was typed. */
  readonly wrong: string | undefined;
  /** What is wrong with that field. It says so itself. */
  readonly error: string;
}>();
