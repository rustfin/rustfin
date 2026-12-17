//! Wasmtime component wrapper around the shared sample plugin logic.

wit_bindgen::generate!({ world: "plugin", path: "wit" });

use rustfin::trial::host;

struct Plugin;

impl Guest for Plugin {
    fn movie_info(title: String) -> String {
        plugin_logic::movie_info(&title)
    }
    fn grow(mb: u32) -> u64 {
        plugin_logic::grow(mb)
    }
    fn spin() -> u64 {
        plugin_logic::spin()
    }
    fn sleep(ms: u32) -> u32 {
        plugin_logic::sleep(ms)
    }
    fn probe_file(path: String) -> String {
        plugin_logic::probe_file(&path)
    }
    fn probe_env(name: String) -> String {
        plugin_logic::probe_env(&name)
    }
    fn probe_clock() -> String {
        plugin_logic::probe_clock()
    }
    fn probe_socket(addr: String) -> String {
        plugin_logic::probe_socket(&addr)
    }
    fn fetch(url: String) -> Result<String, String> {
        host::http_get(&url)
    }
}

export!(Plugin);
