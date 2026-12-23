<!-- One line of a list: what it is, what can be done with it, and why that didn't work. -->
<script module lang="ts">
  /** For a button in a row: the second half of a double click does nothing, or it would undo or repeat the first. */
  export const once = (work: () => unknown) => (event: MouseEvent) => {
    if (event.detail < 2) work();
  };
</script>

<script lang="ts">
  import type { Snippet } from "svelte";
  import Moving from "./Moving.svelte";

  type Props = {
    name: string;
    about: string;
    /** For a row that can be busy: what stands in place of `about` then. */
    busy?: string;
    isBusy?: boolean;
    problem?: string | undefined;
    /** Only there to be looked up. */
    isOver?: boolean;
    children?: Snippet;
  };
  let { name, about, busy, isBusy = false, problem, isOver = false, children }: Props = $props();
</script>

<li>
  {#if isBusy}<div class="moving"><Moving /></div>{/if}
  <div class="words">
    <strong class={{ isOver }}>{name}</strong>
    <!-- Both are always there and in one place, so that no row moves when they take turns. -->
    <p class="hint">
      <span class={{ isAway: isBusy }}>{about}</span>
      {#if busy}<span class={{ isAway: !isBusy }}>{busy}</span>{/if}
    </p>
  </div>
  {#if children}<div class="buttons">{@render children()}</div>{/if}
  {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
</li>

<style>
  li {
    position: relative;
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
    display: grid;
    grid-template-columns: minmax(0, 1fr);
  }

  span {
    grid-area: 1 / 1;
    white-space: pre-line;
  }

  .isAway {
    visibility: hidden;
  }

  /* On the line above the row. */
  .moving {
    position: absolute;
    inset: -1px 0 auto;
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
