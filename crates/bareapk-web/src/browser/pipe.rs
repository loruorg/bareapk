//! Starts a browser with two pipes for the DevTools protocol. No port is opened, so no other program can control it.

use std::io::{PipeReader, PipeWriter, Result};
use std::process::{Child, Command};

/// A started browser. Closing `writer` ends it, also when this process dies.
pub struct Started {
    pub child: Child,
    pub reader: PipeReader,
    pub writer: PipeWriter,
}

#[cfg(unix)]
pub fn start(mut command: Command) -> Result<Started> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    /// Numbers that the browser expects.
    const IN: i32 = 3;
    const OUT: i32 = 4;

    let (to_read, writer) = std::io::pipe()?;
    let (reader, to_write) = std::io::pipe()?;
    let (input, output) = (to_read.as_raw_fd(), to_write.as_raw_fd());
    command.arg("--remote-debugging-pipe");
    // SAFETY: between fork and exec only `fcntl`, `dup2`, `prctl` and `setsid` run, which are safe there. The descriptors are open,
    // because the pipes live until after the start.
    unsafe {
        command.pre_exec(move || {
            let check = |n: i32| if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n) };
            // First above both numbers, because one of the pipes can have them already.
            let high = |fd| check(libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10));
            let (input, output) = (high(input)?, high(output)?);
            check(libc::dup2(input, IN))?;
            check(libc::dup2(output, OUT))?;
            // It ends with this process, also when that is killed. The closed pipe alone leaves it time to write files.
            #[cfg(target_os = "linux")]
            check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong))?;
            // A terminal or a debugger that sends signals to a group does not reach the browser, which ends with its pipe.
            check(libc::setsid()).map(|_| ())
        });
    }
    let child = command.spawn()?;
    Ok(Started { child, reader, writer })
}

#[cfg(windows)]
pub fn start(mut command: Command) -> Result<Started> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

    /// While a pipe can be inherited, every started program would get it.
    static ONE: Mutex<()> = Mutex::new(());

    let (to_read, writer) = std::io::pipe()?;
    let (reader, to_write) = std::io::pipe()?;
    let handles = [to_read.as_raw_handle(), to_write.as_raw_handle()];
    let inherit = |on: bool| {
        for handle in handles {
            let flag = if on { HANDLE_FLAG_INHERIT } else { 0 };
            // SAFETY: the pipes are open until the end of this function.
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flag) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    };
    let [input, output] = handles.map(|h| h as usize);
    command.arg("--remote-debugging-pipe").arg(format!("--remote-debugging-io-pipes={input},{output}"));
    let _turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
    inherit(true)?;
    let child = command.spawn();
    inherit(false)?;
    Ok(Started { child: child?, reader, writer })
}

#[cfg(not(any(unix, windows)))]
pub fn start(_: Command) -> Result<Started> {
    Err(std::io::ErrorKind::Unsupported.into())
}
