//! Programs that a desk of its own needs.

use std::process::{Child, Command, Stdio};

/// Stops a process when nobody needs it any more.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts a program that writes nothing to the output of the test. The error names a program that is missing.
pub fn start(command: &mut Command) -> Result<Running, String> {
    let child = command.stderr(Stdio::null()).stdin(Stdio::null()).spawn();
    child.map(Running).map_err(|error| format!("cannot start {}: {error}", command.get_program().display()))
}
