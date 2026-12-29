//! Native methods of the core libraries.

mod annotations;
mod constants;
mod files;
pub(crate) mod icu;
mod invoke;
mod lang;
mod loaders;
mod posix;
mod proxy;
pub(crate) mod reflect;
mod runtime;
pub(crate) mod start;
mod string;
mod threads;
mod unsafe_;
// `java.util.zip.ZipFile` will use the rest of it.
#[allow(dead_code)]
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
    constants::register(reg);
    posix::register(reg);
    icu::register(reg);
    invoke::register(reg);
    files::register(reg);
}
