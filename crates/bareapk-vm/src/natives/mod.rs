//! Native methods of the core libraries.

mod annotations;
mod lang;
mod loaders;
mod proxy;
mod reflect;
mod runtime;
pub(crate) mod start;
mod string;
mod threads;
mod unsafe_;
mod zip;

use crate::Registry;

/// Adds the natives of `java.*`, `libcore.*` and the libraries below them.
pub fn register(reg: &mut Registry) {
    lang::register(reg);
    string::register(reg);
    threads::register(reg);
    reflect::register(reg);
    annotations::register(reg);
    proxy::register(reg);
    runtime::register(reg);
    unsafe_::register(reg);
}
