//! The machine code of a start image: methods of the platform that most apps use.

use std::path::Path;

use bareapk_vm::Env;
use bareapk_vm::compiled::ahead::Digest32;

/// What the code depends on besides the runtime and the platform.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub(super) fn target() -> String {
    bareapk_jit::ahead::target().unwrap_or_default()
}

#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub(super) fn make(env: &Env, path: &Path, key: &[u8; 32]) -> Result<Option<Digest32>, String> {
    use bareapk_jit::{ahead, profile};
    use bareapk_vm::compiled::ahead::Part;
    let methods = profile::methods(env, bareapk_vm::Ref::NULL, profile::PLATFORM);
    ahead::prepare(env, &methods);
    ahead::make(env, Part::Platform, &methods, path, key)
        .map(|made| Some(made.name))
        .map_err(|e| e.to_string())
}

/// The compiler does not know this processor, and the interpreter runs everything.
#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
pub(super) fn target() -> String {
    String::new()
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
pub(super) fn make(_: &Env, _: &Path, _: &[u8; 32]) -> Result<Option<Digest32>, String> {
    Ok(None)
}
