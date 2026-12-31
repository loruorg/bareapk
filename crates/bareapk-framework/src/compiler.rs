//! The compiler for Java code.

use std::sync::Arc;

pub(crate) use bareapk_jit::Keeper;
pub use bareapk_jit::Options;
pub(crate) use bareapk_jit::profile::noted;
use bareapk_vm::Vm;

/// Gives a runtime its compiler. The interpreter runs everything on processors that the compiler does not know.
pub(crate) fn install(vm: &Arc<Vm>, options: Options) -> Option<Keeper> {
    let keeper = bareapk_jit::install(vm, options);
    keeper.inspect_err(|error| eprintln!("no compiler for Java code: {error}")).ok()
}
