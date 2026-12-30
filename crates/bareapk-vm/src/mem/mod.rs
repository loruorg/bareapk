//! Memory of the runtime: pages, the object range, the heap and its collector.

pub mod collect;
pub mod handles;
pub mod heap;
pub(crate) mod idle;
pub mod range;
pub mod space;
pub mod sys;
