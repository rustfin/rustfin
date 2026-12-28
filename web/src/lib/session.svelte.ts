// The one connection to the server: every call, who is signed in, and live updates.
import { goto } from "$app/navigation";
import { type Account, background, type Client, createClient, type Me, subscribe } from "@rustfin/toolkit";
import { redirect } from "@sveltejs/kit";
import { untrack } from "svelte";
import { Problem, problemIn, refusalOf } from "./problem.ts";

/** Where people land when they didn't ask for a page. */
const START = "/";

const client = createClient({
  baseUrl: "",
  onProfileChanged: startOver,
});

let me = $state.raw<Me>();
let isLost = $state(false);
let wasSignedOut = $state(false);
let isAsking = $state(false);
let reloads = $state(0);
/** How often the server said so since this page was opened. */
const changes = $state({ titles_changed: 0, libraries_changed: 0, progress_changed: 0 });
let stopUpdates = () => {};
/** Goes up when someone comes or goes. */
let visit = 0;
/** Who was here last, while nobody is. */
let last: string | undefined;
const forgets = new Set<() => void>();
let typing: Promise<void> | undefined;
let endTyping: ((problem?: Problem) => void) | undefined;

export const session = {
  get me() {
    return me;
  },
  /** The server can't be reached right now. It is tried again by itself. */
  get isLost() {
    return isLost;
  },
  /** The server ended the last sign-in, not the person on this device. */
  get wasSignedOut() {
    return wasSignedOut;
  },
  /** The dialog for the password has to be open. */
  get isAsking() {
    return isAsking;
  },
  /** Another number whenever the titles on the screen may be old. */
  get titlesVersion() {
    return reloads + changes.titles_changed;
  },
  /** The same for where this person is in their films. */
  get progressVersion() {
    return changes.progress_changed;
  },
};

/**
 * For what is kept about someone: `forget` runs when they go, and when they may see less than before. Returns
 * what ends that.
 */
export function forgetWithThem(forget: () => void) {
  forgets.add(forget);
  return () => void forgets.delete(forget);
}

function forgetAll() {
  for (const forget of forgets) forget();
}

/**
 * The other tabs of this browser, which have the same sign-in. One that isn't in front hears nothing from the
 * server, and would show the films of whoever was here for a moment when someone else gets to it.
 */
const otherTabs = new BroadcastChannel("someone came or went");
const tellOtherTabs = () => otherTabs.postMessage(null);
otherTabs.onmessage = () => {
  if (!me) return;
  forgetAll();
  reload();
  void lookWhoIsHere();
};

type Reply = { status: number; data: unknown; headers: Headers };
type Call<R> = (client: Client) => Promise<R>;
type Good<R> = Extract<R, { status: 200 | 201 | 204 }> extends { data: infer Data } ? Data : never;

/**
 * Sends one call and returns what came back, or throws a `Problem`. When the server wants the password
 * again, it asks for that and then sends the call once more. Not when `isQuiet`: for what loads by itself.
 */
export async function ask<R extends Reply>(call: Call<R>, isQuiet = false): Promise<Good<R>> {
  // Not tracked, or everything that loads by itself would also load again whenever this is looked up again.
  const [asker, during] = [untrack(() => me), visit];
  const reply = await call(client).catch(() => {
    throw new Problem("no_answer");
  });
  // Whoever asked is gone. A yes to them, or a question for their password, isn't for whoever is here now.
  if (asker && during !== visit) throw new Problem("cancelled");
  if (reply.status < 300) return reply.data as Good<R>;
  const problem = problemIn(reply);
  if (problem.code === "password_needed" && !isQuiet) {
    await typePassword();
    if (during !== visit) throw new Problem("cancelled");
    return ask(call);
  }
  // Not what was asked before someone signed in: that says nothing about who is here now.
  if (problem.code === "unauthorized" && me && during === visit) void signedOut();
  throw problem;
}

/** One dialog, also when two calls want it at the same time. */
function typePassword() {
  typing ??= new Promise((resolve, reject) => {
    isAsking = true;
    endTyping = (problem) => {
      isAsking = false;
      typing = endTyping = undefined;
      if (problem) reject(problem);
      else resolve();
    };
  });
  return typing;
}

/** For the dialog: the password was right, or the person closed it. */
export function passwordTyped(isRight: boolean) {
  endTyping?.(isRight ? undefined : new Problem("cancelled"));
}

/** For what this page changed itself: without waiting for the server to say so, which it can't always. */
export function progressChanged() {
  changes.progress_changed += 1;
}

/** Loads again what is on the screen. */
export function reload() {
  reloads += 1;
}

/**
 * Something loaded from the server, and loaded again whenever updates were missed, or the server says that
 * what it `follows` changed. Make it while a component starts.
 */
export class Loaded<T> {
  data = $state.raw<T>();
  problem = $state.raw<Problem>();
  readonly #call: (options?: typeof background) => Promise<T>;
  #turn = 0;
  #answered = 0;

  /** `call` gets options when the page asks by itself: pass them on, or a profile that nobody uses never closes. */
  constructor(call: (options?: typeof background) => Promise<T>, follows?: keyof typeof changes) {
    this.#call = call;
    let options: typeof background | undefined;
    $effect(() => {
      void reloads;
      if (follows) void changes[follows];
      void this.load(options);
      options = background;
    });
    $effect(() =>
      forgetWithThem(() => {
        // Also the answers that are on their way.
        this.#answered = ++this.#turn;
        this.data = this.problem = undefined;
      }),
    );
  }

  async load(options?: typeof background) {
    const turn = ++this.#turn;
    let data: T | undefined;
    const problem = await refusalOf(async () => (data = await this.#call(options)));
    // A slow answer from before a change must not bring back what is gone.
    if (turn < this.#answered) return;
    // What is on the screen stays there while the server is away, or wants the password first.
    if (["no_answer", "password_needed"].includes(problem?.code ?? "") && this.data) return;
    if (problem?.code !== "no_answer" && problem?.code !== "password_needed") this.#answered = turn;
    this.data = data;
    this.problem = problem;
  }

  /**
   * For an effect: asks again and again until it is stopped. Whatever goes wrong changes nothing, because
   * no answer and a proxy's error page are normal while the server starts again.
   */
  watch(every: number, onAnswer?: (data: T) => void) {
    let isOver = false;
    const look = async () => {
      const data = await this.#call();
      if (isOver) return;
      this.data = data;
      this.problem = undefined;
      onAnswer?.(data);
    };
    const wait = () =>
      setTimeout(async () => {
        await refusalOf(look);
        if (!isOver) timer = wait();
      }, every);
    let timer = wait();
    return () => {
      isOver = true;
      clearTimeout(timer);
    };
  }
}

function begin(who: Me) {
  end();
  me = who;
  wasSignedOut = false;
  // A household where nobody is picked gets no updates.
  if (!who.account) return;
  stopUpdates = subscribe(client, {
    onEvent(event) {
      isLost = false;
      if (event.type !== "hello") changes[event.type] += 1;
    },
    onReload() {
      reload();
      void lookWhoIsHere();
    },
    onLost: () => (isLost = true),
    onSignedOut: () => void signedOut(),
  });
}

/** After missed updates: their rights may have changed, or another tab signed in as someone else. */
async function lookWhoIsHere() {
  const during = visit;
  const problem = await refusalOf(async () => {
    const who = await ask((client) => client.getMe(background));
    const [before, now] = [me?.account, who.account];
    if (!before || before.id !== now?.id || who.switch_number !== me?.switch_number) return startOver();
    me = who;
    if (!seesLess(before, now)) return;
    // At once: the answers without what is hidden now can take long, or never come.
    forgetAll();
    reload();
  });
  // Until this is known, the screen may show what they may not see any more.
  if (problem) setTimeout(() => during === visit && void lookWhoIsHere(), 5_000);
}

/** Something may be hidden now that wasn't before. */
const seesLess = (before: Account, now: Account) =>
  now.role !== "admin" &&
  (before.role !== now.role ||
    (now.rating_cap ?? Infinity) < (before.rating_cap ?? Infinity) ||
    before.libraries.some((id) => !now.libraries.includes(id)));

/**
 * Someone else is here: nothing on this screen is theirs. Nor is an address with more than the name of a page
 * in it: that is the film or the search of whoever was here before, and a film would start by itself.
 */
function startOver() {
  if (/^\/[\w-]*$/.test(location.pathname) && !location.search) location.reload();
  else location.replace(START);
}

function end() {
  visit += 1;
  if (me) {
    last = idOf(me);
    forgetAll();
  }
  stopUpdates();
  me = undefined;
  isLost = false;
  passwordTyped(false);
}

/** The server doesn't know this sign-in any more. */
async function signedOut() {
  end();
  tellOtherTabs();
  wasSignedOut = true;
  await goto(signInAddress(location.pathname + location.search + location.hash));
}

/** What comes after `?` in the address of the sign-in page. */
type Asked = Pick<URLSearchParams, "get">;

/** Takes in who just signed in, and goes to the page that the sign-in page was `asked` for. */
export async function enter(who: Promise<Me>, asked: Asked = new URLSearchParams()) {
  const here = await who;
  begin(here);
  tellOtherTabs();
  // It refuses an address no page has, such as one from before an update.
  await goto(nextFor(here, asked)).catch(() => goto(START));
}

export async function signOut() {
  await ask((client) => client.signOut());
  end();
  tellOtherTabs();
  await goto("/sign-in");
}

const idOf = ({ account, household }: Me) => (account ?? household)?.id;

/** With whose page it was, when that is known. In the address, so that it is still there after a reload. */
function signInAddress(next: string) {
  if (next === START) return "/sign-in";
  return `/sign-in?next=${encodeURIComponent(next)}${last ? `&for=${last}` : ""}`;
}

/** The page that was asked for before, unless someone else did: their film or search is nobody else's. */
function nextFor(who: Me, asked: Asked) {
  const whose = asked.get("for");
  return whose && whose !== idOf(who) ? START : insideAddress(asked.get("next"));
}

/** `next` comes from the address, which anyone can write in a link: it never leads to another website. */
function insideAddress(next: string | null) {
  try {
    const url = new URL(next || START, location.origin);
    // The whole address, because a path can start with "//" and would then be another website's.
    if (url.origin === location.origin) return url.href;
  } catch {
    // Not an address at all.
  }
  return START;
}

/** The name of whoever this browser is signed in as, for a page that doesn't go on as them. */
export async function whoIsHere() {
  try {
    const { household, account } = await ask((client) => client.getMe());
    return (household ?? account)?.name;
  } catch (problem) {
    if (problem instanceof Problem && problem.code === "unauthorized") return undefined;
    throw problem;
  }
}

async function isSignedIn() {
  if (me) return true;
  const problem = await refusalOf(async () => begin(await ask((client) => client.getMe())));
  if (problem && problem.code !== "unauthorized") throw problem;
  return !problem;
}

/** For the `load` of every page that needs someone. */
export async function needSignIn(url: URL) {
  if (!(await isSignedIn())) redirect(307, signInAddress(url.pathname + url.search));
}

/** For the `load` of the sign-in page: sends on whoever has no business there. */
export async function needNobody(url: URL) {
  const [setup, isKnown] = await Promise.all([ask((client) => client.getSetup()), isSignedIn()]);
  if (setup.open) redirect(307, "/set-up");
  if (isKnown) redirect(307, nextFor(me!, url.searchParams));
}
