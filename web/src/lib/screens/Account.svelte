<!-- The signed-in page: who you are, your password, your devices, and the people on this server. -->
<script lang="ts">
  import { m } from "#messages";
  import Devices from "../account/Devices.svelte";
  import Password from "../account/Password.svelte";
  import People from "../account/People.svelte";
  import Frame from "../Frame.svelte";
  import { refusalOf } from "../problem.ts";
  import { session, signOut } from "../session.svelte.ts";

  let me = $derived(session.me?.account);
  let problem = $state("");

  async function leave() {
    problem = "";
    problem = (await refusalOf(signOut))?.message ?? "";
  }
</script>

<Frame title={m.account_title()} isWide>
  <!-- Nobody, for the moment it takes to go to the sign-in page. -->
  {#if me}
    <p>
      {me.role === "admin"
        ? m.account_who_admin({ name: me.name })
        : m.account_who_regular({ name: me.name })}
    </p>
    <button class="second" type="button" onclick={leave}>{m.sign_out()}</button>
    <p class="problem" role="alert">{problem}</p>
    <Password {me} />
    <Devices />
    <People {me} />
  {/if}
</Frame>

<style>
  button {
    margin-top: var(--rf-space-m);
  }

  .problem {
    color: var(--rf-error);
  }
</style>
