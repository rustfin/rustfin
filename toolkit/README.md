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
- **A household's sign-in** answers with `account: null`: nobody is watching yet. Create the client with its token, call `getMe`, show `listProfiles`, and let someone open one with `openProfile`. `asks` says what each profile wants first. `leaveProfile` goes back.
- `openProfile` and `leaveProfile` give the device a new `token`. The client goes on with it by itself, but save it: the old one stopped working. After a cookie sign-in it is `null`, and the browser has the new cookie.
- The client sends the number of the last person the server named, so an old screen never acts for someone else. When the server refuses that, or a profile closed by itself, it calls `onProfileChanged` from `createClient`: call `getMe` and show who is there now. A saved token needs `getMe` first, too.
- A grown-up's profile closes after 4 hours without use. Pass `background` to every call the app makes by itself, such as `client.listLibraries(background)`, or it never does.
- **To play a film or an episode**, call `startPlayback`, put the server's address in front of the `address` it returns, and give that to a player, TV or Chromecast. With `kind` `file` it is the title's own file. With `hls` it is a playlist: Safari plays that by itself, most other browsers need a library such as hls.js.
- **A series** is in `listTitles` beside the films, but doesn't play itself: `startPlayback` refuses a series and a season. `getTitle` has its seasons, and in `up_next` the episode to play now. `listEpisodes` has those of a season, and `getTitle` for an episode says in `next` which one comes after it.
- **To carry on**, begin at `start_ms`, and once the player is there send where the person is with `savePosition`: every 10 seconds or so, on pause and after a jump. When the player closes, give the place to `stopPlayback`. `listStarted` has the films they can carry on with, and each series once, with the episode to go on with. That one can be at 0: it comes after the last that they saw.
- **When the player stops**, `getPlayback` says why. After `silence` or `time_limit` call `renewPass` for a new address. After `film_gone` ask again now and then: once the film is back, the old address works again. After anything else, wait for the person. When `ended` is `null` and `refused` isn't, nothing is over, but the server can't convert right now: say so, and let the person try again.
- Save the token as you would a password. `createToken` returns it only once, and `signIn` is for Rustfin's own web app, which gets a cookie instead.
- A `password_needed` error means: let the person type their own password, send it with `confirmPassword`, and try again.
- A website on another address than the server must be in the server's `http.allowed_websites` setting.
