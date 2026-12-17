//! Trial 5 plugin host on Extism: loads the sample plugin with a memory cap, a
//! time cap, no files or environment, and one permission-checked host
//! function, `http_get`.

use std::time::Duration;

use extism::{Manifest, PTR, Plugin, PluginBuilder, UserData, Wasm, host_fn};
use netguard::Guard;

/// Where the build script in the trial folder puts the sample plugin.
pub const PLUGIN_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../plugins/target/wasm32-wasip1/release/plugin_extism.wasm"
);

/// Limits set by the server for one plugin.
pub struct Limits {
    pub memory_mib: u32,
    pub timeout: Duration,
}

host_fn!(pub http_get(guard: Guard; url: String) -> String {
    let guard = guard.get()?;
    let guard = guard.lock().unwrap();
    // WHY a string, not an error: an error here traps the whole plugin call,
    // and a refused request is an answer the plugin should be able to handle.
    Ok(match guard.get(&url) {
        Ok(body) => format!("ok:{body}"),
        Err(e) => e,
    })
});

pub fn plugin_bytes() -> Vec<u8> {
    std::fs::read(PLUGIN_PATH).expect("build the sample plugins first: ./build-plugins.sh")
}

/// Load one plugin instance.
pub fn load(wasm: &[u8], limits: &Limits, guard: Guard) -> Result<Plugin, extism::Error> {
    builder(wasm, limits, guard).build()
}

/// The sealed setup, before it is built. The bench compiles it once and
/// starts many instances from it.
pub fn builder<'a>(wasm: &[u8], limits: &Limits, guard: Guard) -> PluginBuilder<'a> {
    // 64 KiB per WebAssembly page.
    let manifest = Manifest::new([Wasm::data(wasm.to_vec())])
        .with_memory_max(limits.memory_mib * 16)
        .with_timeout(limits.timeout);
    PluginBuilder::new(manifest)
        // WHY on: Rust's standard library on wasm32-wasip1 imports WASI, and
        // Extism refuses to load the plugin without it. Extism builds the WASI
        // context with no folders, no environment and no inherited output.
        .with_wasi(true)
        .with_function("http_get", [PTR], [PTR], UserData::new(guard), http_get)
}
