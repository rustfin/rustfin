# Rustfin toolkit

Talk to a [Rustfin](../README.md) server from TypeScript: typed calls and live updates, in a browser or Bun, with no dependencies. MIT licensed. It is not on npm yet, and it can still change in any way.

```ts
import { createClient, subscribe } from "@rustfin/toolkit";

const client = createClient({ baseUrl: "http://localhost:8420" });

async function load() {
  const reply = await client.getServer();
  if (reply.status === 200) console.log(`Rustfin ${reply.data.version}`);
  else console.error(reply.data.message ?? reply.data.error);
}

await load();
const stop = subscribe(client, {
  onEvent: (event) => console.log(event.type),
  onReload: load,
});
setTimeout(stop, 60_000);
```

- Every route of `/v1` is one call on the client. Your editor lists them, with every answer each can give.
- A refusal is an answer, not an exception: check `status`. A call throws when there was no usable answer, such as no connection.
- Decide by `data.error`. `data.message` is for people, in English.
- Live updates connect again by themselves, with growing waits, until you call the function `subscribe` returned. `onReload` means some may have been missed: load again what is on the screen.
- A website on another address than the server must be in the server's `http.allowed_websites` setting.
