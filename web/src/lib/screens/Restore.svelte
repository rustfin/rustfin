<!-- The screen that starts a new server from a backup: the code, the backups, the question, and waiting for the server. -->
<script lang="ts">
  import type { Backup, RestorePlan, SetupStatus } from "@rustfin/toolkit";
  import { onNavigate } from "$app/navigation";
  import { m } from "#messages";
  import Form from "../Form.svelte";
  import { Problem, refusalOf } from "../problem.ts";
  import { ask } from "../session.svelte.ts";
  import Backups from "../setup/Backups.svelte";
  import Code from "../setup/Code.svelte";
  import Confirm from "../setup/Confirm.svelte";
  import DataLost from "../setup/DataLost.svelte";
  import Page from "../setup/Page.svelte";
  import { Setup } from "../setup/status.svelte.ts";
  import { moment } from "../words.ts";
  import Words from "../Words.svelte";

  const setup = new Setup();
  /** Stays here, for every step. */
  let code = $state("");
  let backups = $state.raw<Backup[]>();
  let choosing = $state<string>();
  /** Holds setup on the server, until it is started or cancelled. */
  let plan = $state.raw<RestorePlan>();
  let answer = $state("");
  /** How the restore went. None: it isn't started. */
  let outcome = $state<"restoring" | "restored" | "failed">();
  let needsRecovery = $state(false);
  let isLong = $state(false);
  /** Why there is a list again. */
  let ended = $state("");
  let isStarting = false;
  /** It was sent, but no answer came, so nobody knows whether it started. */
  let mayHaveStarted = false;
  let hasLeft = false;

  const TITLES = {
    code: m.restore_title,
    choose: m.restore_choose_title,
    confirm: m.restore_confirm_title,
    restoring: m.restore_running_title,
    restored: m.restore_done_title,
    failed: m.restore_failed_title,
  };
  let step = $derived.by((): keyof typeof TITLES => {
    if (outcome) return outcome;
    if (plan) return "confirm";
    return backups ? "choose" : "code";
  });

  async function show() {
    backups = await setup.use(() => ask((client) => client.listSetupBackups({ code })));
  }

  async function choose(backup: string) {
    if (choosing) return;
    choosing = backup;
    ended = "";
    try {
      plan = await setup.use(() => ask((client) => client.prepareSetupRestore({ code, backup })));
      answer = "";
      mayHaveStarted = needsRecovery = false;
      if (hasLeft) await letGo();
    } finally {
      choosing = undefined;
    }
  }

  /** Also when the page is going away: `keepalive` lets the browser send it all the same. */
  const letGo = () =>
    refusalOf(() =>
      ask((client) =>
        client.cancelSetupRestore({ code }, { keepalive: true, signal: AbortSignal.timeout(5_000) }),
      ),
    );

  /** Back to the list. */
  function giveUp(why: string) {
    plan = undefined;
    ended = why;
  }

  async function cancel() {
    if (isStarting) return;
    const held = plan;
    const problem = await letGo();
    const isGone = problem?.code === "conflict";
    if (!problem || isGone) await setup.load();
    // The page went on by itself in the meantime.
    if (plan !== held || outcome || isStarting) return;
    // It may still wait, or run. So the page keeps looking.
    if (problem && !isGone) throw problem;
    if (isGone) over(m.restore_ended());
    else giveUp(m.restore_ended());
  }

  /** The server has nothing that waits for an answer any more. It can be at the restore already. */
  function over(why: string) {
    if (mayHaveStarted) outcome = "restoring";
    else giveUp(why);
  }

  async function start() {
    const { id, asks, recovery_command } = plan!;
    const sent = { code, id, nothing_revoked: asks ? answer === "no" : null };
    isStarting = true;
    try {
      const started = await setup.use(() => ask((client) => client.startSetupRestore(sent)));
      needsRecovery = !!started.recovery_command;
      outcome = "restoring";
    } catch (problem) {
      const code = problem instanceof Problem && problem.code;
      if (code === "no_answer") {
        mayHaveStarted = true;
        // Another answer after this one may come too late.
        needsRecovery ||= answer === "yes" || !!recovery_command;
      }
      if (code === "conflict") over((problem as Problem).message);
      throw problem;
    } finally {
      isStarting = false;
    }
  }

  /** The server says `restoring` until it stops. So when it is back and doesn't, the restore is over. */
  function follow({ open, restoring }: SetupStatus) {
    if (open && restoring) return;
    if (outcome || mayHaveStarted) outcome = open ? "failed" : "restored";
    else giveUp(m.restore_ended());
  }

  let lookEvery = $derived(outcome === "restoring" ? 1_000 : plan && !outcome ? 3_000 : 0);
  $effect(() => (lookEvery ? setup.watch(lookEvery, follow) : undefined));

  $effect(() => {
    if (outcome !== "restoring") return;
    isLong = false;
    const timer = setTimeout(() => (isLong = true), 120_000);
    return () => clearTimeout(timer);
  });

  /** Without this nobody could set the server up for 15 minutes. */
  async function leave() {
    hasLeft = true;
    if (plan && !outcome && !isStarting) await letGo();
  }
  // The next page waits for it, or it would say that a backup is being restored.
  onNavigate(leave);
</script>

<!-- To another website, or a tab that is closed. A browser can also show this same page again. -->
<svelte:window onpagehide={() => void leave()} onpageshow={() => (hasLeft = false)} />

<Page
  {setup}
  title={TITLES[step]()}
  {code}
  isOurs={!!(choosing || plan)}
  isTop={step === "confirm"}
>
  {#if step === "code"}
    <DataLost {setup} />
    <p class="before">{m.restore_text()}</p>
    <Form
      button={m.restore_show()}
      busy={m.restore_show_busy()}
      missing={m.setup_code_missing()}
      faults={{ wrong_code: "code" }}
      send={show}
    >
      <Code bind:value={code} />
    </Form>
  {:else if step === "choose"}
    {#if ended}<p class="before" role="alert">{ended}</p>{/if}
    <Backups backups={backups!} {choosing} {choose} again={show} />
  {:else if step === "confirm"}
    <Confirm plan={plan!} bind:answer send={start} {cancel} />
  {:else if step === "restoring"}
    <p>{m.restore_running()}</p>
    <p class="more" role="status">{isLong ? m.restore_running_long() : ""}</p>
  {:else if step === "restored"}
    <p>{m.restore_done({ time: moment(plan!.backup_made_at) })}</p>
    <p class="more">
      <Words text={needsRecovery ? m.restore_done_no_admin() : m.restore_done_sign_in()} />
    </p>
    <a class="button" href="/sign-in">{m.restore_go_sign_in()}</a>
  {:else}
    <p>{m.restore_failed()}</p>
    <button type="button" onclick={() => (plan = outcome = undefined)}>{m.restore_back()}</button>
  {/if}
  {#if step !== "restoring" && step !== "restored"}
    <a class="quiet" href="/set-up">{m.restore_set_up_instead()}</a>
  {/if}
</Page>

<style>
  .before {
    margin-bottom: var(--rf-space-l);
  }

  .more:not(:empty) {
    margin-top: var(--rf-space-s);
  }

  button,
  .button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }

  .quiet {
    margin-top: var(--rf-space-m);
  }
</style>
