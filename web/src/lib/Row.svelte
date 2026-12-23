<!-- One line of a list: what it is, what can be done with it, and why that didn't work. -->
<script module lang="ts">
  /** For a button in a row: the second half of a double click does nothing, or it would undo or repeat the first. */
  export const once = (work: () => unknown) => (event: MouseEvent) => {
    if (event.detail < 2) work();
  };
</script>

<script lang="ts">
  import type { Snippet } from "svelte";

  type Props = {
    name: string;
    about: string;
    problem?: string | undefined;
    /** Only there to be looked up. */
    isOver?: boolean;
    children?: Snippet;
  };
  let { name, about, problem, isOver = false, children }: Props = $props();
</script>

<li>
  <div class="words">
    <strong class={{ isOver }}>{name}</strong>
    <p class="hint">{about}</p>
  </div>
  {#if children}<div class="buttons">{@render children()}</div>{/if}
  {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
</li>

<style>
  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--rf-space-l);
    padding-block: var(--rf-space-m);
    border-top: 1px solid var(--rf-line);
  }

  .words {
    flex: 1 1 12rem;
    min-width: 0;
  }

  strong {
    display: block;
    text-wrap: balance;
  }

  .hint {
    white-space: pre-line;
  }

  .isOver {
    color: var(--rf-quiet);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-m);
  }

  .problem {
    flex-basis: 100%;
    margin-top: var(--rf-space-xs);
    color: var(--rf-error);
  }
</style>
