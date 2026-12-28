<!-- The dialog for a new library, on the start page of a new server and on the page of the libraries. -->
<script lang="ts">
  import type { Library } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import LibraryForm from "./LibraryForm.svelte";

  type Props = {
    isOpen: boolean;
    /** Nobody has to think of a name for their first one. */
    isFirst: boolean;
    onsaved: () => Promise<unknown>;
    onadded: (library: Library) => unknown;
  };
  let { isOpen = $bindable(), isFirst, onsaved, onadded }: Props = $props();

  function close(library?: Library) {
    isOpen = false;
    if (library) return onadded(library);
  }
</script>

<Dialog {isOpen} title={m.library_add()} isCalm onclose={() => close()}>
  <LibraryForm {isFirst} {onsaved} {close} />
</Dialog>
