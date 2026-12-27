// Turns every answer that isn't a yes into words for the screen.
import type { ApiError, ErrorCode } from "@rustfin/toolkit";
import { m } from "#messages";

/**
 * The server's codes, and three of our own: no usable answer, a question the person closed, and a link
 * that would lead everyone else to their own machine.
 */
export type Code = ErrorCode | "no_answer" | "cancelled" | "only_this_machine";

/** Where the code alone says enough. For every other one the server's message knows more. */
const WORDS: Partial<Record<Code, () => string>> = {
  cancelled: () => "",
  internal_server_error: m.problem_server_fault,
  no_answer: m.problem_no_answer,
  only_this_machine: m.problem_only_this_machine,
  payload_too_large: m.problem_too_long,
  service_unavailable: m.problem_too_busy,
  too_many_requests: m.problem_too_many_tries,
  // Someone who was signed in goes to the sign-in page instead of reading this.
  unauthorized: m.problem_wrong_name_or_password,
  wrong_password: m.problem_wrong_password,
};

/** Its `message` is ready to be shown. */
export class Problem extends Error {
  readonly code: Code;
  /** Seconds until it makes sense to try again. */
  readonly wait: number;
  /** Whom or what the message is about, when it doesn't say. */
  readonly names: string[];

  constructor(code: Code, message?: string, wait = 0, names: string[] = []) {
    super(WORDS[code]?.() ?? message ?? m.problem_unknown());
    this.code = code;
    this.wait = wait;
    this.names = names;
  }
}

/** Does something the server may refuse, and returns why it did. */
export async function refusalOf(work: () => Promise<unknown>) {
  try {
    await work();
  } catch (problem) {
    if (problem instanceof Problem) return problem;
    throw problem;
  }
}

export function problemIn(reply: { data: unknown; headers: Headers }) {
  const { error, message, names } = Object(reply.data) as Partial<ApiError>;
  // Not from Rustfin: a proxy's own page, for one.
  if (!error) return new Problem("no_answer");
  const wait = error === "too_many_requests" ? Number(reply.headers.get("retry-after")) : 0;
  return new Problem(error, message, wait, names);
}
