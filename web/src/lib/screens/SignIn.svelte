<!-- The sign-in screen. -->
<script lang="ts">
  import { goto } from "$app/navigation";
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import { signIn } from "../session.ts";
  import Spot from "../Spot.svelte";

  let name = $state("");
  let password = $state("");
  let shown = $state(false);
  let busy = $state(false);
  let error = $state("");
  // The field to correct. None when the fault isn't in what was typed.
  let wrong = $state<"name" | "password">();
  let nameField: HTMLInputElement;
  let passwordField: HTMLInputElement;

  function refuse(message: string, field?: "name" | "password") {
    error = message;
    wrong = field;
    if (field) (field === "name" ? nameField : passwordField).select();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    if (!name || !password) return refuse(m.sign_in_missing(), name ? "password" : "name");
    busy = true;
    // Emptied, so the same message is read out again when it comes back.
    error = "";
    wrong = undefined;
    try {
      if (await signIn(name, password)) await goto("/");
      else refuse(m.sign_in_refused(), "password");
    } catch {
      refuse(m.sign_in_no_answer());
    } finally {
      busy = false;
    }
  }
</script>

<Frame title={m.sign_in_title()}>
  <form onsubmit={submit} novalidate>
    <label for="name">{m.sign_in_name()}</label>
    <input
      id="name"
      name="name"
      autocomplete="username"
      autocapitalize="none"
      spellcheck="false"
      aria-invalid={wrong === "name"}
      aria-describedby="error"
      bind:value={name}
      bind:this={nameField}
    />
    <label for="password">{m.sign_in_password()}</label>
    <input
      id="password"
      name="password"
      type={shown ? "text" : "password"}
      autocomplete="current-password"
      autocapitalize="none"
      spellcheck="false"
      aria-invalid={wrong === "password"}
      aria-describedby="error"
      bind:value={password}
      bind:this={passwordField}
    />
    <button class="quiet" type="button" onclick={() => (shown = !shown)}>
      {shown ? m.sign_in_hide_password() : m.sign_in_show_password()}
    </button>
    <p id="error" role="alert">{error}</p>
    <button type="submit">{busy ? m.sign_in_busy() : m.sign_in_button()}</button>
  </form>
  <Spot name="sign-in.below" />
</Frame>

<style>
  form {
    display: grid;
  }

  label {
    margin-bottom: var(--rf-space-s);
  }

  input + label {
    margin-top: var(--rf-space-l);
  }

  .quiet {
    justify-self: start;
    margin-top: var(--rf-space-s);
  }

  /* Always there: a screen reader only reads what appears in a place it knows, and the button stays put. */
  p {
    min-height: 1lh;
    margin-block: var(--rf-space-s) var(--rf-space-m);
    color: var(--rf-error);
  }
</style>
