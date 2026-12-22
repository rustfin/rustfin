<!-- The set-up screen: makes the first admin, or says why that can't be done from here. -->
<script lang="ts">
  import { m } from "#messages";
  import Field from "../Field.svelte";
  import Form from "../Form.svelte";
  import Frame from "../Frame.svelte";
  import { Problem } from "../problem.ts";
  import { ask, enter, Loaded } from "../session.svelte.ts";
  import { regroup } from "../setup-code.ts";
  import { time } from "../words.ts";
  import Words from "../Words.svelte";

  const setup = new Loaded(() => ask((client) => client.getSetup()));
  let code = $state("");
  let name = $state("");
  let password = $state("");

  /** Why there is no form. */
  let refusal = $derived(setup.data?.message ?? setup.problem?.message);

  let checkedAt = $state("");

  /** When nothing has changed, the page would look as if the button did nothing. */
  async function lookAgain() {
    await setup.load();
    checkedAt = time(Date.now());
  }

  async function send() {
    try {
      await enter(ask((client) => client.setUp({ code, name, password })));
    } catch (problem) {
      // Someone else was first, or this visitor isn't let in any more. The page then says which.
      const isClosed =
        problem instanceof Problem && ["conflict", "forbidden"].includes(problem.code);
      if (isClosed) await setup.load();
      throw problem;
    }
  }
</script>

{#if setup.data && !setup.data.open}
  <Frame title={m.set_up_done_title()}>
    <p>{m.set_up_done_text()}</p>
    <a class="button" href="/sign-in">{m.sign_in_button()}</a>
  </Frame>
{:else if refusal}
  <Frame title={m.set_up_title()}>
    <p role="alert"><Words text={refusal} /></p>
    <button type="button" onclick={lookAgain}>{m.try_again()}</button>
    <p class="hint" role="status">{checkedAt && m.set_up_checked({ time: checkedAt })}</p>
  </Frame>
{:else if setup.data}
  <Frame title={m.set_up_title()}>
    {#if setup.data.data_will_be_lost}
      <div class="warning">
        <h2>{m.set_up_lost_title()}</h2>
        <p>{m.set_up_lost_text()}</p>
      </div>
    {/if}
    <Form
      button={m.set_up_button()}
      busy={m.set_up_busy()}
      missing={m.set_up_missing()}
      faults={{ wrong_code: "code", unprocessable_entity: "name", password_too_weak: "password" }}
      {send}
    >
      <Field
        name="code"
        label={m.set_up_code()}
        hint={m.set_up_code_hint()}
        autocomplete="off"
        class="code"
        bind:value={code}
        oninput={(event) => (code = regroup(event.currentTarget))}
      />
      <Field
        name="name"
        label={m.set_up_name()}
        hint={m.set_up_name_hint()}
        autocomplete="username"
        bind:value={name}
      />
      <Field
        name="password"
        label={m.password()}
        hint={m.password_rule_admin()}
        type="password"
        autocomplete="new-password"
        bind:value={password}
      />
    </Form>
  </Frame>
{/if}

<style>
  a,
  button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }

  .hint {
    margin-top: var(--rf-space-s);
  }

  .warning {
    padding: var(--rf-space-m);
    margin-bottom: var(--rf-space-l);
    background: var(--rf-raised);
    border: 1px solid var(--rf-accent);
    border-radius: var(--rf-radius);
  }

  .warning h2 {
    margin-bottom: var(--rf-space-xs);
    color: var(--rf-accent);
  }
</style>
