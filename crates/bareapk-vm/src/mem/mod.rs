//! Memory of the runtime: pages, the object range, the heap and its collector.

pub(crate) mod access;
pub(crate) mod cards;
pub(crate) mod changed;
pub(crate) mod check;
pub mod collect;
pub(crate) mod finalizers;
pub mod handles;
pub mod heap;
pub(crate) mod idle;
#[cfg_attr(target_os = "wasi", path = "web/layout.rs")]
pub mod layout;
pub(crate) mod mark;
pub mod present;
#[cfg_attr(target_os = "wasi", path = "web/range.rs")]
pub mod range;
pub(crate) mod recent;
pub mod space;
#[cfg_attr(target_os = "wasi", path = "web/sys.rs")]
pub mod sys;
