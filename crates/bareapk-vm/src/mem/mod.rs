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
pub(crate) mod mark;
pub mod present;
pub mod range;
pub mod space;
pub mod sys;
