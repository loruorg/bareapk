//! Native methods of the core libraries.

mod ahead;
mod alloc_counts;
mod annotations;
mod arrays;
mod bn;
mod builder;
mod compress;
mod constants;
mod crypto;
mod files;
pub(crate) mod icu;
mod invoke;
mod lang;
pub(crate) mod loaders;
mod net;
mod nio;
mod paths;
mod posix;
mod process;
pub(crate) mod proxy;
pub(crate) mod reflect;
mod regex;
mod resources;
pub(crate) mod runtime;
pub(crate) mod start;
mod strict;
mod string;
mod threads;
mod traces;
mod unsafe_;
mod walker;
mod watch;
mod xml;
mod zip;
mod zipfile;

use crate::Registry;

/// Adds the natives of `java.*`, `libcore.*` and the libraries below them.
pub fn register(reg: &mut Registry) {
    lang::register(reg);
    string::register(reg);
    builder::register(reg);
    threads::register(reg);
    reflect::register(reg);
    annotations::register(reg);
    arrays::register(reg);
    proxy::register(reg);
    runtime::register(reg);
    resources::register(reg);
    unsafe_::register(reg);
    constants::register(reg);
    posix::register(reg);
    icu::register(reg);
    invoke::register(reg);
    regex::register(reg);
    nio::register(reg);
    paths::register(reg);
    bn::register(reg);
    compress::register(reg);
    zipfile::register(reg);
    files::register(reg);
    xml::register(reg);
    walker::register(reg);
    watch::register(reg);
    process::register(reg);
    crypto::register(reg);
    net::register(reg);
    // The last one, because it names what the others have added.
    ahead::register(reg);
}
