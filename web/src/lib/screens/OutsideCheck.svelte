<!-- The page of an outside check: says whether this device reached the server from outside, and what to do when not. -->
<script lang="ts">
  import type { SeenDevice } from "@rustfin/toolkit";
  import { onMount } from "svelte";
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import { takeSecret } from "../link-secret.ts";
  import { type Problem, refusalOf } from "../problem.ts";
  import { ask } from "../session.svelte.ts";
  import TryAgain from "../TryAgain.svelte";

  /** A connection over Wi-Fi that was just switched off can hang for minutes. */
  const LONGEST = 10_000;

  const secret = takeSecret();
  let seen = $state.raw<SeenDevice>();
  let problem = $state.raw<Problem>();

  const STATES = {
    asking: { title: m.outside_title, text: m.checking },
    outside: { title: m.outside_works_title, text: m.outside_works },
    home: { title: m.outside_home_title, text: m.outside_home },
    not_sure: { title: m.outside_not_sure_title, text: m.outside_not_sure },
    silent: { title: m.outside_silent_title, text: m.outside_silent },
    dead: { title: m.outside_dead_title, text: m.outside_dead },
    // Too many wrong links, or a busy server.
    other: { title: m.outside_title, text: () => problem?.message ?? "" },
  };

  let now = $derived.by((): keyof typeof STATES => {
    if (!secret || ["not_found", "link_ended"].includes(problem?.code ?? "")) return "dead";
    if (problem) return problem.code === "no_answer" ? "silent" : "other";
    return seen?.from ?? "asking";
  });

  /** Unlike `Loaded`, it keeps no older answer: after one from home, no answer is the news. */
  async function look() {
    problem = await refusalOf(async () => {
      const signal = AbortSignal.timeout(LONGEST);
      seen = await ask((client) => client.answerOutsideCheck({ secret }, { signal }));
    });
  }

  onMount(() => {
    if (secret) void look();
  });
</script>

<!-- One frame for all of it, so that each new title is read out. -->
<Frame title={STATES[now].title()}>
  {#if now === "asking"}
    <p>{STATES[now].text()}</p>
  {:else if now === "dead"}
    <p role="alert">{STATES[now].text()}</p>
  {:else if now === "outside"}
    <div role="alert">
      <p>{STATES[now].text()}</p>
      {#if seen?.over === "ipv6"}<p class="more">{m.outside_works_ipv6()}</p>{/if}
    </div>
    <a class="button" href="/">{m.outside_open()}</a>
  {:else}
    <!-- A new one for each answer: the old one would say that nothing has changed. -->
    {#key now}<TryAgain message={STATES[now].text()} again={look} />{/key}
  {/if}
</Frame>

<style>
  .more {
    margin-top: var(--rf-space-s);
  }

  .button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }
</style>
