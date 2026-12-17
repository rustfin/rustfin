//! Size baseline: the HTTP guard alone, with no WebAssembly engine. The
//! engine bench binaries minus this one is roughly what each engine adds.

fn main() {
    let g = netguard::Guard::new(netguard::Grant::default());
    println!("{:?}", g.get(&std::env::args().nth(1).unwrap_or_default()));
}
