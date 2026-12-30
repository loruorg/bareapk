//! The machine code of a start image: methods of the platform that most apps use.

use std::path::Path;

use bareapk_vm::compiled::ahead::Digest32;
use bareapk_vm::{Env, Ref};

/// What the code depends on besides the runtime and the platform.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub(super) fn target() -> String {
    bareapk_jit::ahead::target().unwrap_or_default()
}

#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub(super) fn make(env: &Env, path: &Path, key: &[u8; 32]) -> Result<Option<Digest32>, String> {
    use bareapk_jit::{ahead, profile};
    use bareapk_vm::compiled::ahead::Part;
    let methods = profile::methods(env, Ref::NULL, profile::PLATFORM);
    ahead::prepare(env, &methods);
    ahead::make(env, Part::Platform, &methods, path, key)
        .map(|made| Some(made.name))
        .map_err(|e| e.to_string())
}

/// The same for an app: the methods that a session has noted, of the app and of the platform, without those that have code.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub(super) fn make_for_app(
    env: &Env,
    loader: Ref,
    list: &str,
    path: &Path,
    key: &[u8; 32],
) -> Result<Option<Digest32>, String> {
    use bareapk_jit::{ahead, profile};
    use bareapk_vm::compiled::ahead::Part;
    let mut methods = profile::methods(env, loader, list);
    methods.retain(|m| m.machine_code().is_none() && m.has_fixed_place());
    if methods.is_empty() {
        return Ok(None);
    }
    ahead::prepare(env, &methods);
    ahead::make(env, Part::App, &methods, path, key).map(|made| Some(made.name)).map_err(|e| e.to_string())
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

#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
pub(super) fn make_for_app(
    _: &Env,
    _: Ref,
    _: &str,
    _: &Path,
    _: &[u8; 32],
) -> Result<Option<Digest32>, String> {
    Ok(None)
}
