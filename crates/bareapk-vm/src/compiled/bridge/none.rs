//! Processors for which nobody makes code. The functions have the types of the others, and no method gets there, because none
//! has machine code.

use super::{Raw, Registers, land, run};
use crate::Env;
use crate::class::Method;

/// # Safety
/// There is no machine code that this could be called with.
pub(crate) unsafe extern "C" fn enter(
    _: &Env,
    _: &Method,
    _: &Registers,
    _: *const u64,
    _: usize,
    _: *const u8,
) -> Raw {
    Raw { integer: 0, float: 0.0 }
}

/// # Safety
/// As above.
pub(crate) unsafe fn enter_loop(_: &Env, _: *mut u32, _: *const u8) -> u64 {
    0
}

/// # Safety
/// As above.
pub(crate) unsafe extern "C" fn leave() {
    let _ = (run, land);
}

/// Nobody gets there, so the contents do not matter.
pub(crate) fn leave_stub() -> Vec<u8> {
    vec![0; crate::compiled::helper::LEAVE]
}

macro_rules! record {
    ($f:path) => {{
        let _ = $f;
    }};
}
pub(crate) use record;
