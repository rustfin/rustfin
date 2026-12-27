<!-- The signed-in page: who you are, your password, your devices, invites, and the people on this server. -->
<script lang="ts">
  import { m } from "#messages";
  import Devices from "../account/Devices.svelte";
  import Password from "../account/Password.svelte";
  import Invites from "../account/Invites.svelte";
  import People from "../account/People.svelte";
  import Frame from "../Frame.svelte";
  import TopBar from "../TopBar.svelte";
  import { refusalOf } from "../problem.ts";
  import { session, signOut } from "../session.svelte.ts";

  let me = $derived(session.me?.account);
  /** Signed in with a household, and nobody is picked: the page for that comes later. */
  let household = $derived(me ? undefined : session.me?.household);
  let problem = $state("");
  let invites = $state<Invites>();

  async function leave() {
    problem = "";
    problem = (await refusalOf(signOut))?.message ?? "";
  }
</script>

<Frame title={m.account_title()} isWide>
  {#snippet bar()}<TopBar />{/snippet}
  <!-- Neither, for the moment it takes to go to the sign-in page. -->
  {#if me || household}
    <p>
      {#if household}
        {m.account_who_household({ name: household.name })}
      {:else if me}
        {me.role === "admin"
          ? m.account_who_admin({ name: me.name })
          : m.account_who_regular({ name: me.name })}
      {/if}
    </p>
    <button class="second" type="button" onclick={leave}>{m.sign_out()}</button>
    <p class="problem" role="alert">{problem}</p>
  {/if}
  {#if me}
    <Password {me} />
    <Devices />
    <Invites bind:this={invites} />
    <People {me} onchanged={() => invites?.load()} />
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
