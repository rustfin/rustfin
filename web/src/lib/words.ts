// Dates, times, lists of names and reasons, the way the page's language writes them.
import type { Reason } from "@rustfin/toolkit";
import { m } from "#messages";

const language = () => document.documentElement.lang;

/** Without a place to break the line, so that no piece of it stands alone. */
const written = (at: number, style: Intl.DateTimeFormatOptions) =>
  new Intl.DateTimeFormat(language(), style).format(at).replaceAll(" ", "\u00a0");

export const day = (at: number) => written(at, { dateStyle: "medium" });

export const list = (names: string[]) => new Intl.ListFormat(language()).format(names);

export const time = (at: number) => written(at, { timeStyle: "medium" });

export const moment = (at: number) => written(at, { dateStyle: "medium", timeStyle: "short" });

/** Of a file, such as `1.4 MB`. */
export function size(bytes: number) {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte"];
  const step = Math.min(Math.floor(Math.log10(Math.max(bytes, 1)) / 3), units.length - 1);
  const style = { style: "unit", unit: units[step]!, maximumFractionDigits: 1 } as const;
  const text = new Intl.NumberFormat(language(), style).format(bytes / 1000 ** step);
  return text.replaceAll(" ", "\u00a0");
}

const REASONS: Record<Reason, () => string> = {
  switched_off: m.people_switched_off,
  needs_password: m.people_needs_password,
  restore_review: m.people_restore_review,
};

/** Why an account is off. */
export const reasons = (off: Reason[]) => list(off.map((reason) => REASONS[reason]()));
