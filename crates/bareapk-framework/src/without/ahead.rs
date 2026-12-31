//! A start image without machine code: this build has no compiler, or the compiler does not know this processor.

use std::path::Path;

use bareapk_vm::compiled::ahead::Digest32;
use bareapk_vm::{Env, Ref};

pub(super) fn target() -> String {
    String::new()
}

pub(super) fn make(_: &Env, _: &Path, _: &[u8; 32]) -> Result<Option<Digest32>, String> {
    Ok(None)
}

pub(super) fn make_for_app(
    _: &Env,
    _: Ref,
    _: &str,
    _: &Path,
    _: &[u8; 32],
) -> Result<Option<Digest32>, String> {
    Ok(None)
}
