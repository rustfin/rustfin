<!-- The backups to choose from, or where to put one. -->
<script lang="ts">
  import type { Backup } from "@rustfin/toolkit";
  import { untrack } from "svelte";
  import { m } from "#messages";
  import { refusalOf } from "../problem.ts";
  import Row, { once } from "../Row.svelte";
  import TryAgain from "../TryAgain.svelte";
  import { moment, size } from "../words.ts";

  type Props = {
    backups: Backup[];
    /** The name of the one that is being checked. */
    choosing: string | undefined;
    choose: (name: string) => Promise<void>;
    again: () => Promise<void>;
  };
  let { backups, choosing, choose, again }: Props = $props();

  let refused = $state<{ name: string; message: string }>();
  let problem = $state("");

  async function take(name: string) {
    refused = undefined;
    const refusal = await refusalOf(() => choose(name));
    if (refusal) refused = { name, message: refusal.message };
  }

  async function look() {
    problem = (await refusalOf(again))?.message ?? "";
  }

  let hasNone = $derived(!backups.some((backup) => backup.made_at));
  let hadNone = untrack(() => hasNone);

  // "Try again" is gone, and the focus would be nowhere. The heading of this list is the page's own.
  $effect(() => {
    if (hadNone && !hasNone) document.querySelector("h1")!.focus();
    hadNone = hasNone;
  });

  // How the server calls it. It is no file.
  const isReplaced = ({ name }: Backup) => name === "replaced";

  function nameOf(backup: Backup) {
    if (isReplaced(backup)) return m.backup_replaced();
    return backup.made_at ? moment(backup.made_at) : backup.name;
  }

  function about(backup: Backup) {
    if (!backup.made_at) return m.backup_unreadable();
    const { made_at, name, version } = backup;
    const facts = m.backup_about({ size: size(backup.size), version: version ?? "" });
    return isReplaced(backup)
      ? m.backup_replaced_about({ time: moment(made_at), facts })
      : m.backup_file({ facts, name });
  }
</script>

{#if backups.length > 0}
  <ul>
    {#each backups as backup (backup.name)}
      <Row
        name={nameOf(backup)}
        about={about(backup)}
        busy={backup.made_at ? m.backup_choosing_about() : undefined}
        isBusy={choosing === backup.name}
        isOver={!backup.made_at}
        problem={refused?.name === backup.name ? refused.message : undefined}
      >
        {#if backup.made_at}
          <!-- Only one at a time: the others wait until this one is checked. The chosen one keeps the focus. -->
          <button
            class="second"
            type="button"
            disabled={!!choosing && choosing !== backup.name}
            aria-disabled={choosing === backup.name}
            aria-label={choosing === backup.name
              ? m.backup_choosing_name()
              : m.backup_choose_name({ name: nameOf(backup) })}
            onclick={once(() => take(backup.name))}
          >
            <span class={{ isAway: choosing === backup.name }}>{m.backup_choose()}</span>
            <span class={{ isAway: choosing !== backup.name }}>{m.backup_choosing()}</span>
          </button>
        {/if}
      </Row>
    {/each}
  </ul>
{/if}
{#if hasNone}
  <div>
    <TryAgain message={problem || m.backups_none()} again={look} />
  </div>
{/if}

<style>
  /* On a phone it stands under the words. */
  .second {
    display: grid;
    align-items: center;
    /* Less than other buttons, so that a file name has room beside it on a phone. */
    padding-inline: var(--rf-space-m);
    margin-block: var(--rf-space-s);
  }

  /* Both words in one place, so that the button is as wide with either. */
  span {
    grid-area: 1 / 1;
  }

  /* They keep their room, or everything below would move. */
  .isAway,
  button:disabled {
    visibility: hidden;
  }

  ul + div {
    margin-top: var(--rf-space-m);
  }
</style>
