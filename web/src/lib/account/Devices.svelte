<!-- The devices you are signed in on. -->
<script lang="ts">
  import type { Device } from "@rustfin/toolkit";
  import { m } from "#messages";
  import { refusalOf } from "../problem.ts";
  import Row from "../Row.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import { day } from "../words.ts";

  const devices = new Loaded(() => ask((client) => client.listMyDevices()));
  let refused = $state<{ id: string; message?: string | undefined }>();
  let heading: HTMLElement;

  async function signOut({ id }: Device) {
    const problem = await refusalOf(() => ask((client) => client.signOutMyDevice(id)));
    refused = { id, message: problem?.message };
    await devices.load();
    // The button is gone, and the focus would be nowhere.
    if (!problem) heading.focus();
  }
</script>

<section>
  <h2 bind:this={heading} tabindex="-1">{m.devices_title()}</h2>
  {#if devices.problem}<p role="alert">{devices.problem.message}</p>{/if}
  <ul>
    {#each devices.data ?? [] as device (device.id)}
      <Row
        name={device.name}
        about={device.this_one
          ? m.devices_this_one()
          : m.devices_times({ since: day(device.signed_in_at), last: day(device.last_used_at) })}
        problem={refused?.id === device.id ? refused.message : undefined}
      >
        {#if !device.this_one}
          <button
            class="quiet"
            type="button"
            aria-label={m.devices_sign_out_name({ name: device.name })}
            onclick={() => signOut(device)}
          >
            {m.sign_out()}
          </button>
        {/if}
      </Row>
    {/each}
  </ul>
</section>
