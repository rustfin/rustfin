// The Rustfin toolkit: everything an app needs to talk to a Rustfin server.
import { getOperations } from "./generated/api";

export * from "./generated/models";
export { type LiveHandlers, subscribe } from "./live";

export type ClientOptions = {
  /** Where the server is, such as `https://rustfin.example.com`. */
  baseUrl: string;
  /** Sent with every request. Leave it out when the browser signs in with a cookie. */
  token?: string | undefined;
};

export type Client = ReturnType<typeof createClient>;

/**
 * One client per server. Its calls answer with `status` and `data`, also when the server refuses.
 * They only throw when no usable answer came: no connection, or something else than Rustfin.
 */
export function createClient({ baseUrl, token }: ClientOptions) {
  const base = baseUrl.replace(/\/+$/, "");
  const send = (path: string, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    if (token) headers.set("Authorization", `Bearer ${token}`);
    return fetch(base + path, { ...init, headers });
  };
  // The generated calls only ever pass a path.
  return getOperations(send as typeof fetch);
}
