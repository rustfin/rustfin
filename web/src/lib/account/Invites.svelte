<!-- Making invites, and the list of all links. The server decides who may, not this page. -->
<script lang="ts">
  import type { Link, NewLink } from "@rustfin/toolkit";
  import { m } from "#messages";
  import Dialog from "../Dialog.svelte";
  import { refusalOf } from "../problem.ts";
  import Reveal from "../Reveal.svelte";
  import Row, { once } from "../Row.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import { moment } from "../words.ts";
  import InviteForm from "./InviteForm.svelte";
  import ShownLink from "./ShownLink.svelte";

  const libraries = new Loaded(() => ask((client) => client.listLibraries()));
  /** The server wants the password for this list, so it waits for a press, and later loads quietly. */
  let isWanted = false;
  const links = new Loaded(async () =>
    isWanted ? ask((client) => client.listLinks(), true) : undefined,
  );
  /** For the other parts of the page, whose changes can make or end links. */
  export const load = () => links.load();
  let problem = $state("");
  let refused = $state<{ id: string; message?: string | undefined }>();
  let isCancelling = false;
  let made = $state.raw<NewLink>();
  let heading: HTMLElement;

  async function show() {
    const refusal = await refusalOf(async () => {
      links.data = await ask((client) => client.listLinks());
      isWanted = true;
      // The button is gone, and the focus would be nowhere.
      heading.focus();
    });
    problem = refusal?.message ?? "";
  }

  function showNew(link: NewLink) {
    made = link;
    void load();
  }

  async function cancel({ id }: Link) {
    // A second try would only say that it has ended already.
    if (isCancelling) return;
    isCancelling = true;
    const refusal = await refusalOf(() => ask((client) => client.cancelLink(id)));
    refused = { id, message: refusal?.message };
    await load();
    isCancelling = false;
    if (links.data?.find((link) => link.id === id)?.state !== "open") heading.focus();
  }

  function nameOf({ kind, account_name, rating_cap }: Link) {
    if (kind === "reset") return m.links_reset({ name: account_name ?? m.links_someone() });
    return rating_cap == null ? m.links_invite() : m.links_invite_age({ age: rating_cap });
  }

  const STATES: Record<Link["state"], (link: Link) => string> = {
    open: ({ ends_at }) => m.links_open({ time: moment(ends_at) }),
    used: ({ kind, account_name }) =>
      kind === "invite"
        ? m.links_joined({ name: account_name ?? m.links_someone() })
        : m.links_used(),
    expired: ({ ends_at }) => m.links_expired({ time: moment(ends_at) }),
    cancelled: () => m.links_cancelled(),
    replaced: () => m.links_replaced(),
  };

  const about = (link: Link) =>
    m.links_about({
      maker: link.made_by_name ?? m.links_someone(),
      state: STATES[link.state](link),
    });
</script>

<section>
  <h2 bind:this={heading} tabindex="-1">{m.invites_title()}</h2>
  {#if libraries.data}
    <Reveal label={m.invite_add()}>
      {#snippet children(close)}
        <InviteForm libraries={libraries.data!} onmade={showNew} {close} />
      {/snippet}
    </Reveal>
  {:else if libraries.problem}
    <p role="alert">{libraries.problem.message}</p>
  {/if}
  {#if links.data}
    {#if links.data.length === 0}<p>{m.links_none()}</p>{/if}
    <ul>
      {#each links.data as link (link.id)}
        <Row
          name={nameOf(link)}
          about={about(link)}
          isOver={link.state !== "open"}
          problem={refused?.id === link.id ? refused.message : undefined}
        >
          {#if link.state === "open"}
            <button
              class="quiet"
              type="button"
              aria-label={m.links_cancel_name({ name: nameOf(link) })}
              onclick={once(() => cancel(link))}
            >
              {m.links_cancel()}
            </button>
          {/if}
        </Row>
      {/each}
    </ul>
  {:else}
    <div>
      <button class="quiet" type="button" onclick={show}>{m.links_show()}</button>
      <p class="problem" role="alert">{problem || links.problem?.message}</p>
    </div>
  {/if}
</section>

<Dialog isOpen={!!made} title={m.shown_invite_title()} onclose={() => (made = undefined)}>
  <ShownLink link={made!} close={() => (made = undefined)} />
</Dialog>

<style>
  .problem {
    margin-top: var(--rf-space-s);
    color: var(--rf-error);
  }
</style>
