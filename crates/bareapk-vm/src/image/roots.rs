//! The section of a start image that leads to all others.

use crate::class::Class;
use crate::class::at::{At, Many};
use crate::image::journal::Call;
use crate::image::table::Row;
use crate::natives::proxy::Proxy;

/// What a session needs before it can use the classes of an image. All references count from the start of the range.
#[repr(C)]
pub(crate) struct Roots {
    /// Where static fields start in a `Class` object.
    pub static_base: u32,
    pub class_class: At<Class>,
    /// In the order of their letters in the runtime.
    pub primitives: [At<Class>; 9],
    /// All classes in the order in which they were linked.
    pub classes: Many<At<Class>>,
    /// The same by the hash of their descriptor.
    pub by_name: Many<Row>,
    /// All other classes of the boot class path by the hash of their descriptor: number of the file plus one, and row.
    pub index: Many<Row>,
    /// Interned strings by their hash.
    pub strings: Many<Row>,
    /// Large objects: place and length.
    pub large: Many<[u32; 2]>,
    /// The end of the part of the heap for small objects.
    pub heap_end: u32,
    /// The ring of references that wait for their queues, or zero.
    pub pending: u32,
    /// Bytes of the table of object starts that the image has.
    pub starts: u32,
    /// Where files may go that the session opens.
    pub files_end: u32,
    /// Calls that each session does again, because they make objects of the host.
    pub calls: Many<Call>,
    pub proxies: Many<Proxy>,
    /// Hashes of the names of the steps that are done, see [`steps`](super::steps).
    pub steps: Many<u32>,
    /// How many words lead to native code. Methods of the image name them.
    pub natives: u32,
}
