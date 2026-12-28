// The films and series on the wall and where someone was in them. It outlives the screen, so the way back from a film is short.
import { background, type TitleInList, type TitleKind } from "@rustfin/toolkit";
import { type Problem, refusalOf } from "../problem.ts";
import { ask, forgetWithThem } from "../session.svelte.ts";

const FIRST_PAGE = 100;
const LONGEST_PAGE = 200;
/** While films keep changing, a page is loaded again at most once in this many milliseconds. */
const PAUSE = 2_000;

type Ask = {
  count: number;
  /** From the start again. What is on the screen stays until that is done. */
  isFresh: boolean;
  options?: typeof background | undefined;
  /** What has to be there too before they are shown. */
  first?: Promise<void> | undefined;
};

class Wall {
  titles = $state.raw<TitleInList[]>([]);
  /** Where the next page starts. None: that was all. Undefined: nothing came yet. */
  next = $state.raw<string | null>();
  problem = $state.raw<Problem>();
  /** What these were found with. The next search has its own films only once they are here. */
  search = $state.raw("");
  /** Which of films and series they are. None: a search has both, and episodes too. */
  kind = $state.raw<TitleKind>();
  /** Which of films and series this person has at all. None: nobody knows yet. */
  kinds = $state.raw<readonly TitleKind[]>();

  /** The first film in sight, and how far the page was scrolled past its top. None: the page was at its start. */
  place: { id: string; past: number } | undefined;
  /** The address of the film that was opened from here last. Its link has the focus when someone is back. */
  opened: string | undefined;
  /** How it was laid out, so that it has its full height at once on the way back. */
  columns = $state(0);
  rowHeight = $state(0);

  #search = "";
  #kind: TitleKind | undefined;
  /** None: nobody looked at them yet. */
  #version: number | undefined;
  #turn = 0;
  #isBusy = false;
  /** They may have changed since they were loaded. */
  #isOld = false;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #notBefore = 0;

  /** Lets go of everything. Also of answers that are on their way. */
  forget() {
    this.#turn += 1;
    clearTimeout(this.#timer);
    this.#isBusy = this.#isOld = false;
    this.#notBefore = 0;
    this.#version = this.place = this.opened = undefined;
    this.kinds = undefined;
    this.#clear();
  }

  #clear() {
    this.titles = [];
    this.next = this.problem = undefined;
  }

  /**
   * Shows what was found, or everything of this kind. But not before `first` is there: the row above them would push
   * them down.
   */
  open(search: string, kind: TitleKind, version: number, first?: Promise<void>) {
    const wanted = search ? undefined : kind;
    if (this.#version !== undefined && search === this.#search && wanted === this.#kind)
      return this.follow(version);
    // Until the answer comes nobody knows whether there are any.
    if (!this.titles.length) this.#clear();
    this.#search = search;
    this.#kind = wanted;
    this.#version = version;
    this.place = this.opened = undefined;
    void this.#load({ count: FIRST_PAGE, isFresh: true, first });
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

  async #load({ count, isFresh, options, first }: Ask) {
    // Only the last one counts: a slow answer to an earlier search must not take its place.
    const turn = ++this.#turn;
    clearTimeout(this.#timer);
    this.#isBusy = true;
    if (isFresh) this.#isOld = false;
    const search = this.#search;
    let kind = isFresh ? this.#kind : this.kind;
    let kinds = this.kinds;
    let titles = isFresh ? [] : this.titles;
    let next = isFresh ? undefined : this.next;
    let pages = 0;
    const problem = await refusalOf(async () => {
      while (true) {
        const limit = titles.length || count > FIRST_PAGE ? LONGEST_PAGE : FIRST_PAGE;
        const page = await ask((client) =>
          client.listTitles(
            { search, limit, ...(kind && { kind }), ...(next && { after: next }) },
            options,
          ),
        );
        if (turn !== this.#turn) return;
        pages += 1;
        kinds = page.kinds;
        // They only have the other one, and then that is what the wall shows.
        if (kind && kinds.length && !kinds.includes(kind)) {
          [kind] = kinds;
          titles = [];
          next = undefined;
          continue;
        }
        // One that got another name in the meantime can come twice.
        const known = new Set(titles.map((title) => title.id));
        titles = [...titles, ...page.titles.filter((title) => !known.has(title.id))];
        next = page.next ?? null;
        if (!next || titles.length >= count) break;
      }
    });
    await first;
    if (turn !== this.#turn) return;
    this.#isBusy = false;
    this.#notBefore = Date.now() + Math.max(pages, 1) * PAUSE;
    if (this.#isOld) this.#plan();
    // What is on the screen stays there while the server is away.
    if (problem && options && problem.code === "no_answer") return;
    this.problem = problem;
    const isSame = search === this.search && kind === this.kind;
    this.search = search;
    this.kind = kind;
    this.kinds = kinds;
    if (problem && isSame && (!isFresh || problem.code === "no_answer")) return;
    this.titles = titles;
    this.next = problem ? null : next;
  }
}

export const wall = new Wall();
forgetWithThem(() => wall.forget());
