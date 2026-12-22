// The example in README.md. It is here so that the type check reads it.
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
