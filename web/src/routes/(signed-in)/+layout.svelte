<!-- Around every page for people who are signed in: the dialog that asks for the password again. -->
<script lang="ts">
  import PasswordAgain from "#lib/PasswordAgain.svelte";

  let { children } = $props();
</script>

{@render children()}
<PasswordAgain />
