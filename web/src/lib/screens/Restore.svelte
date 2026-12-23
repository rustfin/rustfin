<!-- The screen that starts a new server from a backup: the code, the backups, the question, and waiting for the server. -->
<script lang="ts">
  import type { Backup, RestorePlan, SetupStatus } from "@rustfin/toolkit";
  import { onNavigate } from "$app/navigation";
  import { m } from "#messages";
  import Form from "../Form.svelte";
  import Moving from "../Moving.svelte";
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

  /** Longer than the server takes to say that it is still checking, and as long as it takes for any answer. */
  const ANSWERS_WITHIN = 30_000;
  const PAUSE = 1_000;
  /** How long a check goes on without an answer from the server, and how long leaving is tried again. */
  const LOST_FOR = 60_000;

  const setup = new Setup();
  /** Stays here, for every step. */
  let code = $state("");
  let backups = $state.raw<Backup[]>();
  let choosing = $state<string>();
  /** Made up for each press on a backup, so that cancelling it never ends anyone else's. */
  let attempt = "";
  /** Holds setup on the server, until it is started or cancelled. */
  let plan = $state.raw<RestorePlan>();
  let answer = $state("");
  /** How the restore went. None: it isn't started. */
  let outcome = $state<"restoring" | "restored" | "unsure" | "failed">();
  let needsRecovery = $state(false);
  let isLong = $state(false);
  /** Why there is a list again. */
  let ended = $state("");
  let isStarting = false;
  /** It was sent, but no answer came, or that it takes too long, so nobody knows whether it started. */
  let mayHaveStarted = false;
  /** During the check that runs now. */
  let hasLeft = false;

  const TITLES = {
    code: m.restore_title,
    choose: m.restore_choose_title,
    confirm: m.restore_confirm_title,
    restoring: m.restore_running_title,
    restored: m.restore_done_title,
    unsure: m.set_up_done_title,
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
    // Not `randomUUID`: it isn't there on plain http://.
    attempt = [...crypto.getRandomValues(new Uint8Array(16))]
      .map((byte) => byte.toString(16).padStart(2, "0"))
      .join("");
    ended = "";
    hasLeft = false;
    try {
      const checked = await setup.use(() => check(backup));
      if (!checked) return;
      plan = checked;
      answer = "";
      mayHaveStarted = needsRecovery = false;
    } finally {
      choosing = undefined;
    }
  }

  /**
   * Asks until the backup is checked. The server says every 20 seconds that it isn't yet, so that nothing
   * between here and there gives up on it. Returns nothing when the page was left.
   */
  async function check(backup: string) {
    let lostFor = 0;
    while (!hasLeft) {
      const asked = Date.now();
      try {
        const signal = AbortSignal.timeout(ANSWERS_WITHIN);
        const reply = await ask((client) =>
          client.prepareSetupRestore({ code, attempt, backup }, { signal }),
        );
        if (hasLeft) return;
        if (reply.plan) return reply.plan;
        lostFor = 0;
        if (Date.now() - asked < PAUSE) await pause();
      } catch (problem) {
        // A phone that sleeps stands still in the middle of a request. That is no hour without an answer.
        lostFor += Math.min(Date.now() - asked, ANSWERS_WITHIN) + PAUSE;
        if (!isLost(problem) || hasLeft) throw problem;
        if (lostFor > LOST_FOR) {
          // The next press is another attempt, and this one would hold setup beside it.
          await leave();
          throw problem;
        }
        await pause();
      }
    }
  }

  const isLost = (problem: unknown) =>
    problem instanceof Problem && ["no_answer", "service_unavailable"].includes(problem.code);

  const pause = () => new Promise((resolve) => setTimeout(resolve, PAUSE));

  /** Also when the page is going away: `keepalive` lets the browser send it all the same. */
  const letGo = (mine = attempt) =>
    refusalOf(() =>
      ask((client) =>
        client.cancelSetupRestore(
          { code, attempt: mine },
          { keepalive: true, signal: AbortSignal.timeout(5_000) },
        ),
      ),
    );

  /** Back to the list. */
  function giveUp(why: string) {
    plan = outcome = undefined;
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
    else giveUp(m.restore_cancelled());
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
      const signal = AbortSignal.timeout(ANSWERS_WITHIN);
      const started = await setup.use(() =>
        ask((client) => client.startSetupRestore(sent, { signal })),
      );
      needsRecovery = !!started.recovery_command;
      mayHaveStarted = false;
      outcome = "restoring";
    } catch (problem) {
      if (isLost(problem)) {
        mayHaveStarted = true;
        // Another answer after this one may come too late.
        needsRecovery ||= sent.nothing_revoked === false || !!recovery_command;
      }
      if (problem instanceof Problem && problem.code === "conflict") over(problem.message);
      throw problem;
    } finally {
      isStarting = false;
    }
  }

  /** The server says `restoring` until it stops. So when it is back and doesn't, the restore is over. */
  function follow({ open, restoring }: SetupStatus) {
    // The server can be back before the answer to the start is here, and that knows more.
    if (isStarting || (open && restoring)) return;
    // Someone else can have set it up while this page had no connection.
    if (mayHaveStarted && !open) outcome = "unsure";
    else if (outcome && !mayHaveStarted) outcome = open ? "failed" : "restored";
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
    if ((choosing || plan) && !outcome && !isStarting) await Promise.race([letGoForSure(), pause()]);
  }

  /** The network can be gone for a moment, and nobody sees a problem of a page that was left. */
  async function letGoForSure() {
    const [left, mine] = [Date.now(), attempt];
    while (isLost(await letGo(mine)) && Date.now() - left < LOST_FOR) await pause();
  }

  // The next page waits for it, or it would say that a backup is being restored. But not for long: without
  // a network the link would seem dead.
  onNavigate(leave);
</script>

<!-- To another website, or a tab that is closed. -->
<svelte:window onpagehide={() => void leave()} />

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
    <div><Moving /></div>
    <p class="more" role="status">{isLong ? m.restore_running_long() : ""}</p>
  {:else if step === "restored"}
    <p>{m.restore_done({ time: moment(plan!.backup_made_at) })}</p>
    <p class="more">
      <Words text={needsRecovery ? m.restore_done_no_admin() : m.restore_done_sign_in()} />
    </p>
    <a class="button" href="/sign-in">{m.restore_go_sign_in()}</a>
  {:else if step === "unsure"}
    <p>{m.restore_unsure()}</p>
    <p class="more">
      <Words text={needsRecovery ? m.restore_unsure_no_admin() : m.restore_unsure_sign_in()} />
    </p>
    <a class="button" href="/sign-in">{m.restore_go_sign_in()}</a>
  {:else}
    <p>{m.restore_failed()}</p>
    <button type="button" onclick={() => (plan = outcome = undefined)}>{m.restore_back()}</button>
  {/if}
  {#if !["restoring", "restored", "unsure"].includes(step)}
    <a class="quiet" href="/set-up">{m.restore_set_up_instead()}</a>
  {/if}
</Page>

<style>
  .before {
    margin-bottom: var(--rf-space-l);
  }

  div {
    margin-block: var(--rf-space-m);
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
