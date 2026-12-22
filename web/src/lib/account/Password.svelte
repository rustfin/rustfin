<!-- Changing your own password. -->
<script lang="ts">
  import type { Account } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Reveal from "../Reveal.svelte";
  import PasswordForm from "./PasswordForm.svelte";

  let { me }: { me: Account } = $props();
</script>

<section>
  <h2>{m.password()}</h2>
  <Reveal label={m.password_change()}>
    {#snippet children(close)}<PasswordForm {me} {close} />{/snippet}
  </Reveal>
</section>
