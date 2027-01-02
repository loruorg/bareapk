//! A device without a shell.

use std::sync::Arc;

use bareapk_os::Os;

use crate::{Shell, Streams};

/// The exit code of a command that nobody has.
const NOT_FOUND: i32 = 127;

/// If this crate has the program with a name. It has none in this build.
pub fn is_command(_: &str) -> bool {
    false
}

/// This build does not read the rules of time zones, so its clock is that of Greenwich.
pub fn ahead_of_greenwich(_: &Arc<Os>, _: i64) -> i64 {
    0
}

impl Shell {
    /// Runs no command line, and says so.
    pub fn run(&self, _: &str, streams: Streams) -> i32 {
        nothing(&streams)
    }

    /// Runs no program, and says so.
    pub fn exec(&self, _: &[String], _: Option<&str>, _: &[(String, String)], streams: Streams) -> i32 {
        nothing(&streams)
    }

    /// The path of a program with this name. There is none.
    pub fn find(&self, _: &str) -> Option<String> {
        None
    }

    /// Reads no commands, and says so.
    pub fn interact(&self, streams: Streams) -> i32 {
        nothing(&streams)
    }
}

fn nothing(streams: &Streams) -> i32 {
    // A caller that does not read the text still gets the exit code.
    let _ = streams.error.write(b"sh: this build of BareAPK has no shell\n");
    NOT_FOUND
}
