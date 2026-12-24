<!-- The field for the setup code. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import { regroup } from "../setup-code.ts";

  let { value = $bindable() }: { value: string } = $props();
</script>

<Field
  name="code"
  label={m.set_up_code()}
  hint={m.set_up_code_hint()}
  autocomplete="off"
  class="code"
  bind:value
  oninput={(event) => (value = regroup(event.currentTarget))}
/>
