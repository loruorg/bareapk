//! Options for the linker of the program.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, value: &str| std::env::var(name).is_ok_and(|v| v == value);
    // Linux corrects each address in the constants of a program that can lie anywhere, at each start and in memory of the
    // process: 2 MB for each session. A program with a fixed place shares them with all others. macOS and Windows do the same
    // in a way that shares them already. The place is far away from the addresses that 32-bit guests use.
    if is("CARGO_CFG_TARGET_OS", "linux") && is("CARGO_CFG_TARGET_ENV", "gnu") {
        println!("cargo:rustc-link-arg-bin=bareapk=-no-pie");
        println!("cargo:rustc-link-arg-bin=bareapk=-Wl,--image-base=0x100000000000");
    }
}
