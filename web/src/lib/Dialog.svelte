<!-- A question in front of the page. The browser keeps the focus inside, and gives it back at the end. -->
<script lang="ts">
  import { type Snippet, untrack } from "svelte";

  type Props = {
    isOpen: boolean;
    title: string;
    /** On a touch screen the focus goes to its title: a field would bring up the keyboard, over the rest. */
    isCalm?: boolean;
    onclose: () => void;
    children: Snippet;
  };
  let { isOpen, title, isCalm = false, onclose, children }: Props = $props();

  const id = $props.id();
  let dialog: HTMLDialogElement;
  let heading = $state<HTMLElement>();

  $effect(() => {
    if (!isOpen) return dialog.close();
    dialog.showModal();
    if (!isCalm || !matchMedia("(pointer: coarse)").matches) return;
    untrack(() => {
      // Only now: the browser would choose it first everywhere.
      heading!.tabIndex = -1;
      heading!.focus();
    });
  });
</script>

<!-- The browser also says so when we closed it ourselves. -->
<dialog bind:this={dialog} aria-labelledby={id} onclose={() => isOpen && onclose()}>
  {#if isOpen}
    <h2 {id} bind:this={heading}>{title}</h2>
    {@render children()}
  {/if}
</dialog>

<style>
  dialog {
    width: min(100% - 2 * var(--rf-edge-x), var(--rf-form-width) + 2 * var(--rf-space-l));
    max-width: none;
    padding: var(--rf-space-l);
    color: inherit;
    background: var(--rf-raised);
    border: 1px solid var(--rf-line);
    border-radius: var(--rf-radius);
  }

  dialog::backdrop {
    background: var(--rf-backdrop);
  }

  h2 {
    margin-bottom: var(--rf-space-s);
    outline: none;
  }
</style>
