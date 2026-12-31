//! The start image: the state of a runtime after the platform's classes are linked and those that are the same in every
//! session are initialized. One file for each platform and version of the program, mapped by all sessions.
//!
//! Everything inside refers to other parts by offsets from the start of the memory range of the runtime, and each section
//! has a fixed place in that range. So a session changes nothing when it maps the file, and pages that it never writes stay
//! shared. What is written often has no place here: counters, locks and marks of the collector.

/// Classes of the image whose static initializers run again in each session. What they read is different there: the
/// properties and the standard streams. All other classes of the image have seen only what is the same in each session.
pub(crate) const AGAIN: &[&str] = &["java/lang/System"];

pub(crate) mod app;
pub mod app_make;
mod aside;
pub mod format;
pub(crate) mod journal;
mod key;
pub(crate) mod load;
pub mod make;
pub(crate) mod pages;
#[cfg_attr(target_os = "wasi", path = "program_web.rs")]
mod program;
pub(crate) mod ready;
pub(crate) mod roots;
mod settle;
pub mod steps;
pub(crate) mod table;
