<!-- Around the form of an invite or a reset link: looks at the link first, and says what to do when it doesn't work. -->
<script module lang="ts">
  import type { CheckedLink } from "@rustfin/toolkit";

  export type Opened = {
    secret: string;
    link: CheckedLink;
    /** The name of whoever is signed in on this browser already. */
    who: string | undefined;
    /** Sends the form. When the link has ended since it was opened, the page says so. */
    use: (work: () => Promise<void>) => Promise<void>;
  };
</script>

<script lang="ts">
  import type { LinkKind } from "@rustfin/toolkit";
  import type { Snippet } from "svelte";
  import { m } from "#messages";
  import Frame from "./Frame.svelte";
  import { takeSecret } from "./link-secret.ts";
  import { Problem } from "./problem.ts";
  import { ask, Loaded, whoIsHere } from "./session.svelte.ts";
  import TryAgain from "./TryAgain.svelte";

  type Props = { kind: LinkKind; title: string; children: Snippet<[Opened]> };
  let { kind, title, children }: Props = $props();

  const secret = takeSecret();
  const opened = new Loaded(async () => {
    if (!secret) return;
    const [link, who] = await Promise.all([
      ask((client) => client.checkLink({ secret })),
      whoIsHere(),
    ]);
    return { link, who };
  });

  const DEAD = {
    none: { title: m.link_none_title, text: m.link_none },
    unknown: { title: m.link_unknown_title, text: m.link_unknown },
    used: { title: m.link_used_title, text: m.link_used },
    expired: { title: m.link_expired_title, text: m.link_expired },
    cancelled: { title: m.link_cancelled_title, text: m.link_cancelled },
    replaced: { title: m.link_replaced_title, text: m.link_replaced },
  };

  let dead = $derived.by((): keyof typeof DEAD | undefined => {
    if (!secret) return "none";
    const link = opened.data?.link;
    if (opened.problem?.code === "not_found" || (link && link.kind !== kind)) return "unknown";
    return link && link.state !== "open" ? link.state : undefined;
  });

  async function use(work: () => Promise<void>) {
    try {
      await work();
    } catch (problem) {
      const hasEnded =
        problem instanceof Problem && ["link_ended", "not_found"].includes(problem.code);
      if (hasEnded) await opened.load();
      throw problem;
    }
  }
</script>

{#if dead}
  <Frame title={DEAD[dead].title()}>
    <p role="alert">{DEAD[dead].text()}</p>
    {#if dead === "used"}
      <a class="button" href="/sign-in">{m.sign_in_button()}</a>
    {:else}
      <a class="quiet" href="/">{m.error_home()}</a>
    {/if}
  </Frame>
{:else if opened.problem}
  <Frame {title}>
    <TryAgain message={opened.problem.message} again={() => opened.load()} />
  </Frame>
{:else if opened.data}
  <Frame {title}>{@render children({ secret, use, ...opened.data })}</Frame>
{/if}

<style>
  .button {
    width: 100%;
    margin-top: var(--rf-space-l);
  }

  .quiet {
    margin-top: var(--rf-space-s);
  }
</style>
