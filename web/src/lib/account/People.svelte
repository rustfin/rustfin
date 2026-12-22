<!-- Everyone on this server. The server decides who may see and change them, not this page. -->
<script lang="ts">
  import type { Account, Reason } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import { refusalOf } from "../problem.ts";
  import Reveal from "../Reveal.svelte";
  import Row from "../Row.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import { list } from "../words.ts";
  import PersonForm from "./PersonForm.svelte";

  let { me }: { me: Account } = $props();

  const people = new Loaded(() => ask((client) => client.listAccounts()));
  /** Who may not see the others still sees themselves. */
  let shown = $derived(people.data ?? (people.problem ? [me] : []));
  let refused = $state<{ id: string; message?: string | undefined }>();
  let leaving = $state.raw<Account>();
  let heading: HTMLElement;

  const REASONS: Record<Reason, () => string> = {
    switched_off: m.people_switched_off,
    needs_password: m.people_needs_password,
    restore_review: m.people_restore_review,
  };

  const isSwitchedOff = (person: Account) => person.off.includes("switched_off");

  function about({ role, off, has_password }: Account) {
    const roleName = role === "admin" ? m.people_admin() : m.people_regular();
    if (off.length > 0) {
      return m.people_off({
        role: roleName,
        reasons: list(off.map((reason) => REASONS[reason]())),
      });
    }
    return has_password
      ? m.people_on({ role: roleName })
      : m.people_no_password({ role: roleName });
  }

  async function change({ id }: Account, work: () => Promise<unknown>) {
    const problem = await refusalOf(work);
    refused = { id, message: problem?.message };
    await people.load();
    return !problem;
  }

  const flip = (person: Account) =>
    change(person, () =>
      ask((client) =>
        isSwitchedOff(person)
          ? client.switchAccountOn(person.id)
          : client.switchAccountOff(person.id),
      ),
    );

  async function remove(person: Account) {
    leaving = undefined;
    const isGone = await change(person, () => ask((client) => client.removeAccount(person.id)));
    // The button is gone with the row, and the focus would be nowhere.
    if (isGone) heading.focus();
  }
</script>

<section>
  <h2 bind:this={heading} tabindex="-1">{m.people_title()}</h2>
  {#if people.problem}<p role="alert">{people.problem.message}</p>{/if}
  <Reveal label={m.people_add()}>
    {#snippet children(close)}<PersonForm onadded={() => people.load()} {close} />{/snippet}
  </Reveal>
  <ul>
    {#each shown as person (person.id)}
      <Row
        name={person.id === me.id ? m.people_you({ name: person.name }) : person.name}
        about={about(person)}
        problem={refused?.id === person.id ? refused.message : undefined}
      >
        <button
          class="quiet"
          type="button"
          aria-label={isSwitchedOff(person)
            ? m.people_switch_on_name({ name: person.name })
            : m.people_switch_off_name({ name: person.name })}
          onclick={(event) => {
            // The second half of a double click would undo the first.
            if (event.detail < 2) void flip(person);
          }}
        >
          {isSwitchedOff(person) ? m.people_switch_on() : m.people_switch_off()}
        </button>
        <button
          class="quiet"
          type="button"
          aria-label={m.people_remove_name({ name: person.name })}
          onclick={() => (leaving = person)}
        >
          {m.people_remove()}
        </button>
      </Row>
    {/each}
  </ul>
</section>

<Dialog
  isOpen={!!leaving}
  title={m.people_remove_title({ name: leaving?.name ?? "" })}
  onclose={() => (leaving = undefined)}
>
  <p>{m.people_remove_text()}</p>
  <div class="buttons">
    <button type="button" onclick={() => remove(leaving!)}>{m.people_remove()}</button>
    <!-- svelte-ignore a11y_autofocus (the safe answer first: Enter opened this, and may still be held) -->
    <button class="quiet" type="button" autofocus onclick={() => (leaving = undefined)}>
      {m.cancel()}
    </button>
  </div>
</Dialog>

<style>
  .buttons {
    display: flex;
    gap: var(--rf-space-l);
    margin-top: var(--rf-space-l);
  }

  .buttons :first-child {
    flex: 1;
  }
</style>
