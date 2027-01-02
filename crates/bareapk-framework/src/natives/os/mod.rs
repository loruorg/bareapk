//! `android.os` and what is below it in `com.android.internal.os`.

pub(crate) mod binder;
mod clock;
pub(crate) mod debug;
pub(crate) mod front;
mod hooks;
mod incremental;
pub(crate) mod looper;
pub(crate) mod memory;
mod observer;
pub(crate) mod parcel;
mod power;
pub(crate) mod process;
pub(crate) mod program_call;
mod programs;
mod properties;
pub(crate) mod proxy_files;
pub(crate) mod remote;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    binder::register(reg);
    clock::register(reg);
    debug::register(reg);
    hooks::register(reg);
    incremental::register(reg);
    looper::register(reg);
    memory::register(reg);
    observer::register(reg);
    parcel::register(reg);
    power::register(reg);
    process::register(reg);
    programs::register(reg);
    properties::register(reg);
    proxy_files::register(reg);
}
