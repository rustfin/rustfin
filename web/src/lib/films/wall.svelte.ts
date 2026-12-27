// The films on the wall and where someone was in them. It outlives the screen, so the way back from a film is short.
import { background, type TitleInList } from "@rustfin/toolkit";
import { type Problem, refusalOf } from "../problem.ts";
import { ask } from "../session.svelte.ts";

const FIRST_PAGE = 100;
const LONGEST_PAGE = 200;
/** While films keep changing, a page is loaded again at most once in this many milliseconds. */
const PAUSE = 2_000;

type Ask = {
  count: number;
  /** From the start again. What is on the screen stays until that is done. */
  isFresh: boolean;
  options?: typeof background | undefined;
};

class Wall {
  titles = $state.raw<TitleInList[]>([]);
  /** Where the next page starts. None: that was all. Undefined: nothing came yet. */
  next = $state.raw<string | null>();
  problem = $state.raw<Problem>();
  search = $state.raw("");

  /** The first film in sight, and how far the page was scrolled past its top. None: the page was at its start. */
  place: { id: string; past: number } | undefined;
  /** The film that was opened last. */
  opened: string | undefined;
  /** How it was laid out, so that it has its full height at once on the way back. */
  columns = $state(0);
  rowHeight = $state(0);

  #viewer: string | undefined;
  #version: number | undefined;
  #turn = 0;
  #isBusy = false;
  /** They may have changed since they were loaded. */
  #isOld = false;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #notBefore = 0;

  /** Shows these films to this person, and keeps nothing of anyone else. */
  open(viewer: string, search: string, version: number) {
    if (viewer === this.#viewer && search === this.search) return this.follow(version);
    if (viewer !== this.#viewer) {
      this.titles = [];
      this.next = undefined;
    }
    this.#viewer = viewer;
    this.search = search;
    this.#version = version;
    this.place = this.opened = undefined;
    void this.#load({ count: FIRST_PAGE, isFresh: true });
  }

  /** Loads them again if they may have changed since. */
  follow(version: number) {
    if (version === this.#version) return;
    this.#version = version;
    this.#isOld = true;
    if (!this.#isBusy) this.#plan();
  }

  #plan() {
    clearTimeout(this.#timer);
    this.#timer = setTimeout(
      () => void this.#load({ count: this.titles.length, isFresh: true, options: background }),
      this.#notBefore - Date.now(),
    );
  }

  /** The next page, unless one is on its way. */
  more() {
    if (this.#isBusy || !this.next || this.problem) return;
    void this.#load({ count: this.titles.length + 1, isFresh: false });
  }

  async again() {
    await this.#load({ count: Math.max(this.titles.length, FIRST_PAGE), isFresh: true });
  }

  find = (id: string) => this.titles.find((title) => title.id === id);

  async #load({ count, isFresh, options }: Ask) {
    // Only the last one counts: a slow answer to an earlier search must not take its place.
    const turn = ++this.#turn;
    clearTimeout(this.#timer);
    this.#isBusy = true;
    if (isFresh) this.#isOld = false;
    const { search } = this;
    let titles = isFresh ? [] : this.titles;
    let next = isFresh ? undefined : this.next;
    let pages = 0;
    const problem = await refusalOf(async () => {
      do {
        const limit = titles.length || count > FIRST_PAGE ? LONGEST_PAGE : FIRST_PAGE;
        const page = await ask((client) =>
          client.listTitles({ search, limit, ...(next && { after: next }) }, options),
        );
        if (turn !== this.#turn) return;
        pages += 1;
        // One that got another name in the meantime can come twice.
        const known = new Set(titles.map((title) => title.id));
        titles = [...titles, ...page.titles.filter((title) => !known.has(title.id))];
        next = page.next ?? null;
      } while (next && titles.length < count);
    });
    if (turn !== this.#turn) return;
    this.#isBusy = false;
    this.#notBefore = Date.now() + Math.max(pages, 1) * PAUSE;
    if (this.#isOld) this.#plan();
    // What is on the screen stays there while the server is away.
    if (problem && options && problem.code === "no_answer") return;
    this.problem = problem;
    if (problem && (!isFresh || problem.code === "no_answer")) return;
    this.titles = titles;
    this.next = problem ? null : next;
  }
}

export const wall = new Wall();
