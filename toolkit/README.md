# Rustfin toolkit

Talk to a [Rustfin](../README.md) server from TypeScript: typed calls and live updates, in a browser or Bun, with no dependencies. MIT licensed. It is not on npm yet, and it can still change in any way.

```ts
import { createClient, subscribe } from "@rustfin/toolkit";

const baseUrl = "http://localhost:8420";
const signIn = await createClient({ baseUrl }).createToken({
  name: "alex",
  password: process.env.PASSWORD ?? "",
});
if (signIn.status !== 200) throw new Error(signIn.data.message);
const client = createClient({ baseUrl, token: signIn.data.token });

async function load() {
  const reply = await client.listLibraries();
  if (reply.status === 200) console.log(reply.data.map((library) => library.name));
  else console.error(reply.data.message ?? reply.data.error);
}

await load();
const stop = subscribe(client, {
  onEvent: (event) => console.log(event.type),
  onReload: load,
  onSignedOut: () => console.log("Sign in again"),
});
setTimeout(stop, 60_000);
```

- Every route of `/v1` is one call on the client. Your editor lists them, with every answer each can give.
- A refusal is an answer, not an exception: check `status`. A call throws when there was no usable answer, such as no connection.
- Decide by `data.error`. `data.message` is for people, in English.
- Live updates connect again by themselves, with growing waits, until you call the function `subscribe` returned. `onReload` means some may have been missed: load again what is on the screen. `onLost`, if you give it, means the server can't be reached right now.
- `onSignedOut` means the server no longer knows this sign-in: someone signed the device out, the password changed or the account was switched off. The updates have stopped then. Sign in, and call `subscribe` again.
- Save the token as you would a password. `createToken` returns it only once, and `signIn` is for Rustfin's own web app, which gets a cookie instead.
- A `password_needed` error means: let the admin type their password, send it with `confirmPassword`, and try again.
- A website on another address than the server must be in the server's `http.allowed_websites` setting.
