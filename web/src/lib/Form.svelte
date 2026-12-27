<!-- A form that sends once at a time, and says what went wrong and how long to wait: under the field it is about, or else above the button. -->
<script lang="ts">
  import { type Snippet, tick } from "svelte";
  import { m } from "#messages";
  import { setForm } from "./form.ts";
  import { type Code, refusalOf } from "./problem.ts";
  import Words from "./Words.svelte";

  type Props = {
    button: string;
    /** On the button while it sends. */
    busy: string;
    /** Said when a field is empty. */
    missing: string;
    /** The name of the field each problem is about. */
    faults?: Partial<Record<Code, string>>;
    send: () => Promise<void>;
    /** Shows a second button. It can be refused too. */
    oncancel?: () => unknown;
    children: Snippet;
  };
  let { button, busy, missing, faults = {}, send, oncancel, children }: Props = $props();

  let form: HTMLFormElement | undefined;
  let isBusy = $state(false);
  let error = $state("");
  let wrong = $state<string>();
  /** Until when the server takes no more tries, and how many seconds that is. */
  let until = $state(0);
  let left = $state(0);
  setForm({
    get wrong() {
      return wrong;
    },
    get error() {
      return error;
    },
  });

  function refuse(message: string, field?: string) {
    error = message;
    wrong = field;
    // The form can be gone by the time the server answers.
    if (!field || !form) return;
    // The first answer, when it is a question.
    const at = form.querySelector<HTMLInputElement>(`[name="${field}"]`)!;
    at.focus();
    at.select();
    // What is said below it can be out of sight, or below buttons that stay in sight.
    void tick().then(() => at.parentElement?.scrollIntoView({ block: "nearest" }));
  }

  /** Takes back what it said: for when what that was about has changed in another way than by typing. */
  export function clear() {
    error = "";
    wrong = undefined;
    until = 0;
  }

  async function say(work: () => unknown) {
    // Emptied, so the same message is read out again when it comes back.
    clear();
    const problem = await refusalOf(async () => work());
    if (!problem) return;
    if (problem.wait) until = Date.now() + problem.wait * 1000;
    refuse(problem.message, faults[problem.code]);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (isBusy) return;
    const empty = form!.querySelector<HTMLInputElement>("input:invalid");
    if (empty) return refuse(missing, empty.name);
    isBusy = true;
    try {
      await say(send);
    } finally {
      isBusy = false;
    }
  }

  $effect(() => {
    if (!until) return;
    const count = () => {
      left = Math.ceil((until - Date.now()) / 1000);
      if (left > 0) return;
      until = 0;
      error = "";
    };
    count();
    const timer = setInterval(count, 500);
    return () => clearInterval(timer);
  });

  const minutes = (seconds: number) =>
    `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
</script>

<form bind:this={form} onsubmit={submit} novalidate>
  {@render children()}
  <div class="said">
    <!-- Always there: a screen reader only reads what appears in a place it knows. -->
    <p class="error" role="alert"><Words text={wrong ? "" : error} /></p>
    <!-- Apart, or every second would be read out. -->
    {#if until}<p class="left">{m.form_wait({ time: minutes(left) })}</p>{/if}
  </div>
  <div class="buttons">
    <button type="submit">{isBusy ? busy : button}</button>
    {#if oncancel}
      <button class="quiet" type="button" onclick={() => say(oncancel)}>{m.cancel()}</button>
    {/if}
  </div>
</form>

<style>
  form {
    display: grid;
    gap: var(--rf-space-l);
  }

  /* No room of its own while there is nothing to say. */
  .said {
    margin-top: calc(-1 * var(--rf-space-l));
  }

  .error:not(:empty) {
    margin-top: var(--rf-space-m);
  }

  .left {
    font-variant-numeric: tabular-nums;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-l);
  }

  [type="submit"] {
    flex: 1;
  }
</style>
