<!-- What restoring this backup does, and the question before it when the server can't be sure. -->
<script lang="ts">
  import type { RestorePlan } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Choice from "../Choice.svelte";
  import Form from "../Form.svelte";
  import { list, moment } from "../words.ts";
  import Words from "../Words.svelte";

  type Props = {
    plan: RestorePlan;
    /** `no`: nothing was taken away. `yes`: something was, or nobody knows. Empty until it is answered. */
    answer: string;
    send: () => Promise<void>;
    cancel: () => Promise<void>;
  };
  let { plan, answer = $bindable(), send, cancel }: Props = $props();

  let isUnsure = $derived(answer === "yes");
  let recordTime = $derived(moment(plan.record_at ?? 0));
  let gone = $derived(
    plan.gone_names.length === plan.gone
      ? m.restore_gone_names({ names: list(plan.gone_names) })
      : m.restore_gone_count({ count: plan.gone }),
  );
</script>

<div class="before">
  <p>{m.restore_from({ time: moment(plan.backup_made_at) })}</p>
  <p>{m.restore_signs_out()}</p>
  {#if plan.gone > 0}<p>{gone}</p>{/if}
  {#if plan.record_from === "nowhere"}<p>{m.restore_no_list()}</p>{/if}
  {#if plan.type_again.includes("tmdb_key")}<p>{m.restore_tmdb_key()}</p>{/if}
  {#if plan.type_again.includes("dns_token")}<p><Words text={m.restore_dns_token()} /></p>{/if}
</div>
<Form
  button={m.restore_button()}
  busy={m.restore_busy()}
  missing={m.restore_missing()}
  {send}
  oncancel={cancel}
>
  {#if plan.asks}
    <Choice
      name="answer"
      label={m.restore_question({ time: recordTime })}
      hint={m.restore_question_hint()}
      options={[
        { value: "no", label: m.restore_answer_no() },
        { value: "yes", label: m.restore_answer_yes() },
      ]}
      bind:value={answer}
    />
  {/if}
  <!-- Always there: a screen reader only reads what appears in a place it knows. -->
  <div class="after" role="status">
    {#if isUnsure}
      <p>{m.restore_all_off()}</p>
    {:else if answer === "no"}
      <p>{m.restore_all_back({ time: recordTime })}</p>
    {/if}
    {#if isUnsure || plan.recovery_command}<p><Words text={m.restore_no_admin()} /></p>{/if}
  </div>
  <p class="hint">{m.restore_until({ time: moment(plan.answer_by) })}</p>
</Form>

<style>
  div {
    display: grid;
    gap: var(--rf-space-s);
  }

  .before {
    margin-bottom: var(--rf-space-l);
  }

  /* No room of its own while there is nothing to say. */
  .after:empty {
    margin-top: calc(-1 * var(--rf-space-l));
  }
</style>
