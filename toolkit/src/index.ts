// The Rustfin toolkit: everything an app needs to talk to a Rustfin server.
import { getOperations } from "./generated/api";
import type { ApiError, Me, Switched } from "./generated/models";

export * from "./generated/models";
export { type LiveHandlers, subscribe } from "./live";

export type ClientOptions = {
  /** Where the server is, such as `https://rustfin.example.com`. */
  baseUrl: string;
  /** Sent with every request. Leave it out when the browser signs in with a cookie. */
  token?: string | undefined;
  /**
   * A call was refused because someone else may be watching on this device by now, or nobody. Call
   * `getMe` and show who that is, or load the whole app again. It can come more than once.
   */
  onProfileChanged?: () => void;
};

export type Client = ReturnType<typeof createClient>;

/**
 * Give this to a call the app makes by itself, such as `client.listLibraries(background)`. Without it a
 * grown-up's profile that nobody uses never closes. Live updates have it already.
 */
export const background = { headers: { "Rustfin-Background": "1" } };

/**
 * One client per server. Its calls answer with `status` and `data`, also when the server refuses.
 * They only throw when no usable answer came: no connection, or something else than Rustfin.
 *
 * It remembers who is watching from the last answer that said so (`getMe`, `signIn`, `openProfile` and
 * the like), and every call after that only works for that person. So show the person in those answers.
 * With a token of its own it is always the token's person: who signs in, sets up or joins through it
 * changes nothing for it.
 */
export function createClient({ baseUrl, token, onProfileChanged }: ClientOptions) {
  const base = baseUrl.replace(/\/+$/, "");
  let switchNumber: Me["switch_number"];
  /** How often someone came through here. */
  let visits = 0;

  const send = async (path: string, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    const sent = switchNumber;
    if (token) headers.set("Authorization", `Bearer ${token}`);
    if (sent != null) headers.set("Rustfin-Switch-Number", String(sent));
    const reply = await fetch(base + path, { ...init, headers });
    // A late refusal of what an earlier screen sent is no news to the app.
    if (reply.status === 403 && onProfileChanged && sent === switchNumber) {
      const refusal: Partial<ApiError> = await reply.clone().json().catch(() => ({}));
      if (refusal.error === "profile_changed") queueMicrotask(onProfileChanged);
    }
    return reply;
  };

  /** Goes on as whoever the answer says is there. `isVisit`: because of this call. */
  const follow =
    <Sent extends unknown[], R extends { status: number; data: unknown }>(
      call: (...sent: Sent) => Promise<R>,
      isVisit = true,
    ) =>
    async (...sent: Sent) => {
      const before = visits;
      const reply = await call(...sent);
      // Who was there before says nothing about who came since.
      if (reply.status === 200 && (isVisit || visits === before)) {
        if (isVisit) visits += 1;
        const who = reply.data as Partial<Switched>;
        switchNumber = who.switch_number;
        // The one before it stopped working.
        if (token && who.token) token = who.token;
      }
      return reply;
    };

  // The generated calls only ever pass a path.
  const calls = getOperations(send as typeof fetch);
  // These sign a browser in, with a cookie. A client with a token stays whoever that token is for.
  const signsIn: typeof follow = (call) => (token ? call : follow(call));
  return {
    ...calls,
    // Every call that answers who is there, except `createToken`: that token is for another client.
    getMe: follow(calls.getMe, false),
    signIn: signsIn(calls.signIn),
    setUp: signsIn(calls.setUp),
    join: signsIn(calls.join),
    openProfile: follow(calls.openProfile),
    leaveProfile: follow(calls.leaveProfile),
  };
}
