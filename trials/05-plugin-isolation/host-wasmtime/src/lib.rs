//! Trial 5 plugin host on plain Wasmtime with the component model: loads the
//! sample plugin with a memory cap, a time cap (epoch interruption), WASI with
//! nothing granted and a frozen clock, and one permission-checked host import,
//! `http-get`.

use std::time::Duration;

use netguard::Guard;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{
    HostMonotonicClock, HostWallClock, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
};

wasmtime::component::bindgen!({ world: "plugin", path: "../plugins/plugin-component/wit" });

/// Where the build script in the trial folder puts the sample plugin.
pub const PLUGIN_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../plugins/target/wasm32-wasip2/release/plugin_component.wasm"
);

/// How often the time-cap ticker fires.
const TICK: Duration = Duration::from_millis(10);

/// Limits set by the server for one plugin.
pub struct Limits {
    pub memory_mib: usize,
    pub timeout: Duration,
}

/// Per-instance state: WASI, resource limits and the plugin's grants.
pub struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    guard: Guard,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl rustfin::trial::host::Host for State {
    fn http_get(&mut self, url: String) -> Result<String, String> {
        self.guard.get(&url)
    }
}

/// A clock stuck at zero, so plugins cannot time things on the host.
struct Frozen;
impl HostWallClock for Frozen {
    fn resolution(&self) -> Duration {
        Duration::from_secs(1)
    }
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}
impl HostMonotonicClock for Frozen {
    fn resolution(&self) -> u64 {
        1_000_000_000
    }
    fn now(&self) -> u64 {
        0
    }
}

/// A compiled plugin, ready to be started many times.
pub struct Host {
    engine: Engine,
    linker: Linker<State>,
    component: Component,
}

/// One running plugin instance.
pub struct Instance {
    pub store: Store<State>,
    pub plugin: Plugin,
    ticks: u64,
}

impl Instance {
    /// Call into the plugin with a fresh time cap.
    pub fn call<R>(&mut self, f: impl FnOnce(&Plugin, &mut Store<State>) -> R) -> R {
        self.store.set_epoch_deadline(self.ticks);
        f(&self.plugin, &mut self.store)
    }
}

impl Host {
    pub fn new(wasm: &[u8]) -> wasmtime::Result<Self> {
        let mut config = Config::new();
        // WHY epochs, not fuel: epochs cost far less per instruction and the
        // cap we want is wall-clock time, not instruction count.
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let weak = engine.weak();
        std::thread::spawn(move || {
            while let Some(e) = weak.upgrade() {
                e.increment_epoch();
                drop(e);
                std::thread::sleep(TICK);
            }
        });
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        Plugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |s| s)?;
        let component = Component::new(&engine, wasm)?;
        Ok(Self {
            engine,
            linker,
            component,
        })
    }

    pub fn start(&self, limits: &Limits, guard: Guard) -> wasmtime::Result<Instance> {
        // WASI defaults are closed: no folders, no environment, no network.
        // Only the clocks are swapped for frozen ones.
        let wasi = WasiCtxBuilder::new()
            .wall_clock(Frozen)
            .monotonic_clock(Frozen)
            .build();
        let state = State {
            wasi,
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(limits.memory_mib << 20)
                .trap_on_grow_failure(true)
                .build(),
            guard,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        let ticks = (limits.timeout.as_millis() / TICK.as_millis()).max(1) as u64;
        store.set_epoch_deadline(ticks);
        let plugin = Plugin::instantiate(&mut store, &self.component, &self.linker)?;
        Ok(Instance {
            store,
            plugin,
            ticks,
        })
    }
}

pub fn plugin_bytes() -> Vec<u8> {
    std::fs::read(PLUGIN_PATH).expect("build the sample plugins first: ./build-plugins.sh")
}
