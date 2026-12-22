<!-- The devices you are signed in on. -->
<script lang="ts">
  import type { Device } from "@rustfin/toolkit";
  import { SvelteSet } from "svelte/reactivity";
  import { m } from "#messages";
  import { refusalOf } from "../problem.ts";
  import Row, { once } from "../Row.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import { day } from "../words.ts";

  const devices = new Loaded(() => ask((client) => client.listMyDevices()));
  let refused = $state<{ id: string; message?: string | undefined }>();
  /** These keep their place until the list is loaded again, or a double click would sign out the next one too. */
  const gone = new SvelteSet<string>();
  let heading: HTMLElement;

  async function signOut({ id }: Device) {
    const problem = await refusalOf(() => ask((client) => client.signOutMyDevice(id)));
    // Signed out already, from somewhere else.
    const isGone = !problem || problem.code === "not_found";
    refused = isGone ? undefined : { id, message: problem.message };
    if (!isGone) return;
    gone.add(id);
    // The button is gone, and the focus would be nowhere.
    heading.focus();
  }

  function about({ id, this_one, signed_in_at, last_used_at }: Device) {
    if (gone.has(id)) return m.devices_signed_out();
    if (this_one) return m.devices_this_one();
    return m.devices_times({ since: day(signed_in_at), last: day(last_used_at) });
  }
</script>

<section>
  <h2 bind:this={heading} tabindex="-1">{m.devices_title()}</h2>
  {#if devices.problem}<p role="alert">{devices.problem.message}</p>{/if}
  <ul>
    {#each devices.data ?? [] as device (device.id)}
      <Row
        name={device.name}
        about={about(device)}
        problem={refused?.id === device.id ? refused.message : undefined}
      >
        {#if !device.this_one && !gone.has(device.id)}
          <button
            class="quiet"
            type="button"
            aria-label={m.devices_sign_out_name({ name: device.name })}
            onclick={once(() => signOut(device))}
          >
            {m.sign_out()}
          </button>
        {/if}
      </Row>
    {/each}
  </ul>
</section>
