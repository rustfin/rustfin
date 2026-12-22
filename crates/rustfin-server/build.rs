//! Tells cargo to rebuild when a migration or a file of the web app is added: the program embeds both folders, and
//! cargo can't see that. Stops a release build that would have no web app.

use std::{env, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=migrations");
    // A debug build reads the web app from its folder while it runs.
    if env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }
    println!("cargo:rerun-if-changed=../../web/build");
    if !Path::new("../../web/build/index.html").exists() {
        println!(
            "cargo::error=a release build needs the web app: run `bun install` and `bun run build` in web/ first"
        );
    }
}
