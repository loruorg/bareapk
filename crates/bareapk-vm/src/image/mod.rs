//! The start image: the state of a runtime after the platform's classes are linked and those that are the same in every
//! session are initialized. One file for each platform and version of the program, mapped by all sessions.
//!
//! Everything inside refers to other parts by offsets from the start of the memory range of the runtime, and each section
//! has a fixed place in that range. So a session changes nothing when it maps the file, and pages that it never writes stay
//! shared. What is written often has no place here: counters, locks and marks of the collector.

pub mod format;
