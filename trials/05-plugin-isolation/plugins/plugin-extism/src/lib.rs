//! Extism wrapper around the shared sample plugin logic.

use extism_pdk::*;

#[host_fn]
extern "ExtismHost" {
    fn http_get(url: String) -> String;
}

#[plugin_fn]
pub fn movie_info(title: String) -> FnResult<String> {
    Ok(plugin_logic::movie_info(&title))
}

#[plugin_fn]
pub fn grow(mb: String) -> FnResult<String> {
    Ok(plugin_logic::grow(mb.parse()?).to_string())
}

#[plugin_fn]
pub fn spin(_: ()) -> FnResult<String> {
    Ok(plugin_logic::spin().to_string())
}

#[plugin_fn]
pub fn sleep(ms: String) -> FnResult<String> {
    Ok(plugin_logic::sleep(ms.parse()?).to_string())
}

#[plugin_fn]
pub fn probe_file(path: String) -> FnResult<String> {
    Ok(plugin_logic::probe_file(&path))
}

#[plugin_fn]
pub fn probe_env(name: String) -> FnResult<String> {
    Ok(plugin_logic::probe_env(&name))
}

#[plugin_fn]
pub fn probe_clock(_: ()) -> FnResult<String> {
    Ok(plugin_logic::probe_clock())
}

#[plugin_fn]
pub fn probe_socket(addr: String) -> FnResult<String> {
    Ok(plugin_logic::probe_socket(&addr))
}

/// Ask the host to fetch a URL. The host decides; the answer starts with
/// "ok:" or "denied:".
#[plugin_fn]
pub fn fetch(url: String) -> FnResult<String> {
    Ok(unsafe { http_get(url)? })
}
