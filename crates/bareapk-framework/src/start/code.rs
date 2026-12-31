//! The machine code of a start image: methods of the platform that most apps use.

use std::path::Path;

use bareapk_vm::compiled::ahead::Digest32;
use bareapk_vm::{Env, Ref};

/// What the code depends on besides the runtime and the platform.
pub(super) fn target() -> String {
    bareapk_jit::ahead::target().unwrap_or_default()
}

pub(super) fn make(env: &Env, path: &Path, key: &[u8; 32]) -> Result<Option<Digest32>, String> {
    use bareapk_jit::{ahead, profile};
    use bareapk_vm::compiled::ahead::Part;
    let methods = profile::methods(env, Ref::NULL, profile::PLATFORM);
    ahead::prepare(env, &methods);
    ahead::make(env, Part::Platform, &methods, path, key)
        .map(|made| Some(made.name))
        .map_err(|e| e.to_string())
}

/// The same for an app, out of the notes of its last session.
pub(super) fn make_for_app(
    env: &Env,
    loader: Ref,
    list: &str,
    path: &Path,
    key: &[u8; 32],
) -> Result<Option<Digest32>, String> {
    if list.is_empty() {
        return Ok(None);
    }
    let find = |name: &str| env.link_class(loader, name);
    let made = bareapk_jit::ahead::make_kept(env, &find, list, path, key);
    made.map(|made| Some(made.name)).map_err(|e| e.to_string())
}
