//! Programs that run beside the app, each as a process of its own.

use bareapk_os::{Errno, Os};

pub(crate) const SIGKILL: i32 = 9;
/// Exit codes of programs that a signal has ended begin here.
const SIGNALS: i32 = 128;

/// Waits for the end of a child and gives its exit code.
pub(crate) fn wait(os: &Os, pid: i32) -> i32 {
    loop {
        match os.wait_child(pid, 0) {
            Ok(Some((_, status))) if status & 0x7f == 0 => return status >> 8,
            Ok(Some((_, status))) => return SIGNALS + (status & 0x7f),
            Err(Errno::EINTR) if !os.has_ended() => {}
            _ => return SIGNALS + SIGKILL,
        }
    }
}
