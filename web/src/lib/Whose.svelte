<!--
  Not seen: tells a password manager whose password a form is about, when the form doesn't ask for a name. Without
  it the password is kept under no name or an older one, and the sign-in page is filled in wrong.
-->
<script lang="ts">
  let { name }: { name: string } = $props();
</script>

<input type="text" autocomplete="username" value={name} readonly hidden />

<style>
  input {
    display: none;
  }
</style>
