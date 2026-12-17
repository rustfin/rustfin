# Trial 5: plugin isolation on the server

Result: passed. Both engines can hold a plugin to the plan's rules. One gap is shared by both: the time cap does not cut short a wait the host carries out (such as a WASI sleep), so the server must also bound each whole plugin call. The pick is **plain Wasmtime with the component model**.

Stage 6a of the plan says server plugins are WebAssembly, sealed, with memory, time and network limits. A plugin may only do what it asked for at install, and the server checks every action. Plugin internet access goes through a list of allowed sites that holds across redirects, and home-network addresses are blocked unless granted. This trial checks whether that is possible, and which engine to build it on: Extism or Wasmtime.

## What was built

The prototype is in [`trials/05-plugin-isolation/`](../../trials/05-plugin-isolation/), in its own Cargo workspace, apart from the server.

- `plugins/plugin-logic`: one small sample plugin, written in Rust. It answers the movie-info hook with JSON. It also misbehaves on purpose: it allocates too much memory, loops forever, and tries to read files, environment variables, the clock and open its own network connections.
- `plugins/plugin-extism`: that plugin wrapped for Extism (Rust PDK 1.4.1, built for `wasm32-wasip1`, 129 KB; also for `wasm32-unknown-unknown`, 91 KB).
- `plugins/plugin-component`: the same plugin wrapped as a Wasmtime component, with its interface in a WIT file (`wit-bindgen` 0.64, built for `wasm32-wasip2`, 164 KB).
- `host-extism`: a host on Extism 1.42.0 (which runs Wasmtime 50.0.4 inside).
- `host-wasmtime`: a host on Wasmtime 51.0.1 and `wasmtime-wasi` 51.0.1.
- `netguard`: the `http_get` both hosts give to plugins. It uses reqwest, with redirects turned off so every hop comes back to be checked. Each hop must be an allowed site. Every address the name resolves to is checked against home-network and other private ranges with [`reqwest-ssrf-guard`](https://crates.io/crates/reqwest-ssrf-guard)'s `is_local_network`. The connection is then pinned to the checked addresses, and system proxies are ignored. It speaks plain `http` only: reqwest's TLS feature pulls in `webpki-root-certs`, whose CDLA-Permissive-2.0 license is not on the `deny.toml` allow list (see What the plan should change).

To run it:

```sh
rustup target add wasm32-wasip1 wasm32-wasip2 wasm32-unknown-unknown
cd trials/05-plugin-isolation
./build-plugins.sh
cargo test
cargo run --release -p host-extism --example bench_extism
cargo run --release -p host-wasmtime --example bench_wasmtime
```

The tests use made-up `.test` names and a small web server on the test's own computer, so nothing outside is reached.

## Checks

Each limit was set to 32 MiB of memory and 200 ms of time.

| Check | Extism | Wasmtime |
|---|---|---|
| Memory cap: plugin asks for 64 MiB, is stopped, a new plugin still works | Pass ("oom") | Pass ("forcing trap when growing memory") |
| Time cap: endless loop stopped | Pass, after 200 ms | Pass, after 195 ms |
| Time cap: plugin asks WASI to sleep 1 second | Fail: the call takes the full second, then ends as "timeout" | Fail: the call takes the full second, then ends as an interrupt |
| No file access (`/etc/hostname`) | Pass | Pass |
| No environment variables (0 visible) | Pass | Pass |
| No network connections of its own | Pass ("not supported") | Pass ("permission denied") |
| No real clock | Fail with WASI on: the plugin reads the real time and the host can't change that. Pass with WASI off, but then the plugin can't use Rust's standard library parts that need WASI | Pass: the host gives a frozen clock |
| `http_get` reaches an allowed site | Pass | Pass |
| `http_get` refuses: a site not granted, `127.0.0.1`, `10.x`, `192.168.x`, `169.254.169.254`, `::1`, an allowed name pointing at `192.168.x`, `169.254.x` or `::1`, and a redirect from an allowed site to a site not granted, to `127.0.0.1` or to a name pointing at `192.168.x` | Pass | Pass |
| A plugin granted no sites gets no internet | Pass | Pass |
| Movie-info hook round trip (title in, JSON out) | Pass | Pass |

`netguard` has its own tests for the same refusals, plus `::ffff:127.0.0.1`, a name that returns one public and one private address, and `file://` links. Two deliberate breaks proved those tests work: turning off the private-address check, and letting reqwest follow redirects on its own, each made a test fail.

## Numbers

Release build on x86-64 Linux. Each figure is the range over three runs, so treat them as rough.

| | Extism | Wasmtime |
|---|---|---|
| Compile the plugin | 19.7 to 19.8 ms | 21 to 24 ms |
| Start an instance and make the first call (average of 200) | 194 to 214 µs | 59 to 61 µs |
| Movie-info call on a running instance (average of 20,000) | 3.1 µs | 0.30 to 0.31 µs |
| Plugin calls `http_get`, host refuses (round trip) | 5.0 to 5.1 µs | 0.57 to 0.58 µs |
| Memory per running instance | 245 to 246 KiB | 56 KiB |
| Size added to the server program | 17.7 MB | 16.5 MB |

Size added is the bench program's size (stripped) minus a program with only `netguard` in it (1.9 MB). Extism is built with its default features off. Wasmtime is built with only the parts the host uses; with Wasmtime's default features it added 21.6 MB (measured when `netguard` still had TLS; the other two sizes did not change when TLS was dropped).

Extism costs more per call because every input and output is copied through its own memory layer, on top of Wasmtime.

## Comparison

**Safety.** Extism runs on Wasmtime, so the sandbox itself is the same. The difference is in control. Plain Wasmtime lets the server set every WASI piece: clocks, randomness, folders, network. Its network defaults are closed. Extism builds the WASI setup for you, with no way to swap the clock. Extism also turns on plugin output if the server's environment has `EXTISM_ENABLE_WASI_OUTPUT` set.

Extism's built-in HTTP does not meet the plan's rule. Its source ([`pdk.rs` at v1.42.0](https://github.com/extism/extism/blob/v1.42.0/runtime/src/pdk.rs)) checks only the first URL's host against the allowed list, then lets ureq follow up to 10 redirects with no further check and no private-address check. This was read in the source, not tested. The trial turns that feature off and uses `netguard` for both engines.

**Security fixes.** With Wasmtime the server picks its Wasmtime version and can take a fix the day it ships. With Extism the server waits for an Extism release. Extism 1.42.0 needs Wasmtime 50, while Wasmtime 51 is already out. This time Extism's release came one day after Wasmtime's 50.0.4 security release on GitHub, and three days after on crates.io.

**Writing the host.** Extism is shorter: about 60 lines against about 150 for Wasmtime, which needs its own time-cap ticker, clock and limits setup. The Wasmtime code is plain and only needs writing once.

**Writing a plugin.** Extism passes bytes, usually JSON, and has PDKs for [Rust, JavaScript, Go, Haskell, AssemblyScript, C, Zig and .NET](https://extism.org/docs/concepts/pdk). Components use a WIT file as the contract. Tools generate typed code from it for [Rust, JavaScript, Python, Go, C and C++, C# and MoonBit](https://component-model.bytecodealliance.org/language-support.html). For Rust, the component version was the easier of the two: plain functions with typed arguments and results, where the Extism version needs `#[plugin_fn]` wrappers, string parsing and an `unsafe` call for each host function. For JavaScript and Go, Extism's tools are simpler today. A WIT file also gives plugin authors one versioned description of every hook, which suits a public plugin system.

**Maturity and releases.** Wasmtime is a Bytecode Alliance project (19,000 GitHub stars, more than 100 commits in the last month). It ships a new major version on the 20th of each month. Every 12th version is a long-term release with security fixes for 24 months; others get 2 months ([release policy](https://docs.wasmtime.dev/stability-release.html)). Extism (5,900 stars) has had 6 commits in the last six months, mostly Wasmtime upgrades. Its Rust PDK last changed in February 2026.

**License.** Wasmtime: Apache-2.0 with LLVM exception. Extism: BSD-3-Clause, plus Wasmtime underneath. Both can be used in an AGPL-3.0 server.

**A future plugin panel in the web app.** Neither engine gets in the way, because the panel would be data the plugin sends to the server, and the web app draws it. With components, a hook like `settings-form: func() -> list<field>` makes that data typed and checkable at install. With Extism it would be JSON checked by hand. Both have ways to run plugins in a browser (Extism's JS SDK, `jco` for components), but the plan doesn't need that.

## The pick: Wasmtime with the component model

Same sandbox as Extism, with full control of what a plugin sees. Calls are about 9 to 10 times cheaper, instances start about 3.4 times faster and use about 4 times less memory. Security fixes are on our own schedule, and a typed, versioned plugin contract comes free. Extism's main gain, a shorter host, matters less than those, and its own HTTP feature would have to be turned off anyway.

## What the plan should change

- Name Wasmtime and the component model in stage 6a. The plugin contract is a WIT file, and plugins build for `wasm32-wasip2`.
- Follow Wasmtime's long-term releases (48 now, then 60) so security fixes keep coming without monthly upgrades. The trial used 51; the API may differ a little on 48.
- Never use an engine's built-in HTTP. Plugins get one host `http-get` that checks every redirect hop, checks every resolved address, pins the connection to those addresses and ignores proxies, as `netguard` does.
- Give plugins a frozen or coarse clock. If a plugin needs the time, offer it through a host function that rounds it.
- Bound the whole plugin call, not only plugin code. The time cap stops plugin code, but a wait the host carries out is not interrupted: a WASI sleep ran its full second under a 200 ms cap on both engines, and a slow web request would do the same. Use Wasmtime's async WASI and put one timeout around each plugin call (not tested here), and give every host function its own deadline. `netguard` sets 10 seconds per hop, over up to 6 hops, and its DNS lookup has no timeout; the server version needs one deadline over the whole fetch.
- Decide how the server's `http-get` gets TLS. reqwest's TLS feature pulls in `webpki-root-certs` (CDLA-Permissive-2.0), which `cargo deny check` refuses today. It is only built for WebAssembly targets, so one option is limiting `[graph] targets` in `deny.toml` to the platforms that ship; the other is allowing the license. Either is a `deny.toml` change for the maintainer to approve.
- Wasmtime's memory cap is per memory. Also cap the number of memories, tables and instances so the total is bounded.
- After a plugin is stopped by a cap, throw that instance away and start a fresh one. Starting one costs about 60 µs, so a fresh instance per event is affordable.
- The home-network block also covers `100.64.0.0/10`, which some VPNs use. A plugin that needs a device there must ask for home-network access for that site.
- The install-time permission list maps directly to what `netguard` takes: a list of sites, and which of them may point at the home network.

## Fallback

If Wasmtime's component model falls short, Extism with `netguard` as its only HTTP is the fallback, in one of two forms. With WASI off, plugins have no real clock and no WASI sleep, but they lose the parts of Rust's standard library that need WASI. With WASI on, the server accepts that plugins read the real time, and still needs its own way to bound a WASI sleep, since Extism builds the WASI setup itself and the async fix above is Wasmtime's.

## Not tested

- Extism's built-in HTTP redirect gap (read in the source only).
- `http_get` over `https`: the trial build has no TLS.
- A time bound that covers host waits, such as async WASI with a timeout around the call.
- Timing side channels and other attacks inside the engine itself.
- Address pinning against a real DNS server that changes its answer.
- Plugins written in languages other than Rust.
- The other plugin hooks in the plan (event listener, scheduled job, extra routes). They would be more WIT functions on the same setup.
- Any operating system other than Linux on x86-64.
