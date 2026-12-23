<!-- The backups to choose from, or where to put one. -->
<script lang="ts">
  import type { Backup } from "@rustfin/toolkit";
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
        isOver={!backup.made_at}
        problem={refused?.name === backup.name ? refused.message : undefined}
      >
        <!-- Only one at a time: the others wait until this one is checked. -->
        {#if backup.made_at && (!choosing || choosing === backup.name)}
          <button
            class="second"
            type="button"
            aria-label={choosing ? undefined : m.backup_choose_name({ name: nameOf(backup) })}
            onclick={once(() => take(backup.name))}
          >
            {choosing ? m.backup_choosing() : m.backup_choose()}
          </button>
        {/if}
      </Row>
    {/each}
  </ul>
{/if}
{#if !backups.some((backup) => backup.made_at)}
  <div>
    <TryAgain message={problem || m.backups_none()} again={look} />
  </div>
{/if}

<style>
  /* On a phone it stands under the words. */
  .second {
    margin-block: var(--rf-space-s);
  }

  ul + div {
    margin-top: var(--rf-space-m);
  }
</style>
