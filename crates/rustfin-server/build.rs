//! Tells cargo to rebuild when a migration file is added: the program embeds the folder, and cargo can't see that.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
