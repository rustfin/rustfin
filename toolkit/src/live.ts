// Live updates: one connection that comes back by itself until the app stops it.
import type { LiveEvent } from "./generated/models";
import type { Client } from "./index";

const FIRST_WAIT = 1_000;
const LONGEST_WAIT = 30_000;

export type LiveHandlers = {
  onEvent: (event: Exclude<LiveEvent, { type: "reload" }>) => void;
  /** Updates may have been missed: load again what is on the screen. */
  onReload: () => void;
  /** The server can't be reached. Comes again after each failed try, until `onReload` says it is back. */
  onLost?: () => void;
  /** The server says nobody is signed in any more. It is not asked again: sign in, then subscribe again. */
  onSignedOut: () => void;
};

/**
 * Listens until the returned function is called. A failure is tried again, with growing waits,
 * except when nobody is signed in any more.
 * In a browser the connection closes while the page is hidden, because without HTTP/2 a browser
 * allows only six per server, over all its tabs.
 */
export function subscribe(client: Client, { onEvent, onReload, onLost, onSignedOut }: LiveHandlers) {
  const page = globalThis.document as Document | undefined;
  let connection: AbortController | undefined;
  let missed = false;

  async function listen(signal: AbortSignal) {
    // A mistake in the app's own handler must surface as one, not look like a lost connection.
    const tell = (handler: () => void) => queueMicrotask(() => signal.aborted || handler());
    let wait = FIRST_WAIT;
    while (!signal.aborted) {
      // An open connection may end for good reasons, so only a failed try means the server is away.
      let answered = false;
      try {
        // The generated reader can reconnect too, but gives up for good on a proxy's own page.
        const reply = await client.openLive({ signal, reconnect: false });
        if (reply.status === 200) {
          for await (const event of reply.stream) {
            answered = true;
            wait = FIRST_WAIT;
            if (missed || event.type === "reload") tell(onReload);
            missed = false;
            if (event.type !== "reload") tell(() => onEvent(event));
          }
        } else if (reply.status === 401) {
          tell(() => {
            stop();
            onSignedOut();
          });
          return;
        } else if (reply.status === 403) {
          // The server is there. Nobody is picked, or the app was told that someone else is.
          answered = true;
        }
      } catch {
        // No connection, or a cut one: the same as an answer that ended.
      }
      missed = true;
      if (!answered && onLost) tell(onLost);
      await pause(wait, signal);
      wait = Math.min(wait * 2, LONGEST_WAIT);
    }
  }

  function follow() {
    if (page?.hidden) {
      connection?.abort();
      connection = undefined;
      missed = true;
    } else if (!connection) {
      connection = new AbortController();
      void listen(connection.signal);
    }
  }

  function stop() {
    page?.removeEventListener("visibilitychange", follow);
    connection?.abort();
  }

  page?.addEventListener("visibilitychange", follow);
  follow();
  return stop;
}

function pause(time: number, signal: AbortSignal) {
  return new Promise<void>((resolve) => {
    if (signal.aborted) return resolve();
    const end = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", end);
      resolve();
    };
    const timer = setTimeout(end, time);
    signal.addEventListener("abort", end);
  });
}
