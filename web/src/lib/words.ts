// Dates, times, lists of names and reasons, the way the page's language writes them.
import type { Reason } from "@rustfin/toolkit";
import { m } from "#messages";

const language = () => document.documentElement.lang;

export const day = (at: number) =>
  new Intl.DateTimeFormat(language(), { dateStyle: "medium" }).format(at);

export const list = (names: string[]) => new Intl.ListFormat(language()).format(names);

export const time = (at: number) =>
  new Intl.DateTimeFormat(language(), { timeStyle: "medium" }).format(at);

export const moment = (at: number) =>
  new Intl.DateTimeFormat(language(), { dateStyle: "medium", timeStyle: "short" }).format(at);

const REASONS: Record<Reason, () => string> = {
  switched_off: m.people_switched_off,
  needs_password: m.people_needs_password,
  restore_review: m.people_restore_review,
};

/** Why an account is off. */
export const reasons = (off: Reason[]) => list(off.map((reason) => REASONS[reason]()));
