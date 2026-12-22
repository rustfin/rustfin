// The example in README.md. It is here so that the type check reads it.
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
