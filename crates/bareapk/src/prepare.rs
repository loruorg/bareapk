//! Makes the start image of a platform, which lets apps start faster and share memory.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use crate::{Failure, FailureKind, Result};

/// The work takes a processor for some seconds. An app that has no picture yet needs it more, but some never have one.
const AT_MOST: Duration = Duration::from_secs(8);

/// What the `prepare` command does. The image belongs to this program, so another one does not find it. The result says what
/// was made, and it is None if there was nothing to do.
pub fn run(platform: &Path) -> Result<Option<String>> {
    let made = bareapk_framework::make_start_image(platform, None)?;
    Ok(made.map(|made| {
        let size = made.class_bytes + made.table_bytes + made.heap_bytes;
        format!("Prepared {} classes, {} MB", made.classes, size >> 20)
    }))
}

/// The same in a process of the program that runs the sessions.
fn command(program: &Path, platform: &Path) -> Command {
    // An app that is open keeps its speed.
    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("nice");
        command.args(["-n", "10"]).arg(program);
        command
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(program);
        command.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
        command
    };
    command.arg("prepare").arg(platform).stdin(Stdio::null()).stdout(Stdio::null());
    command
}

/// Lets another process make the image for an app that started without one, after its first picture. That process goes on when
/// the app ends, so also a short run leaves an image for the next one.
pub(crate) fn make_after_start(platform: PathBuf, app: Arc<bareapk_framework::App>) {
    let work = move || {
        app.runtime().wait_for_picture(AT_MOST);
        drop(app);
        let made = std::env::current_exe().and_then(|program| apart(&mut command(&program, &platform)));
        let why = match made {
            Ok(status) if status.success() => return,
            Ok(status) => status.to_string(),
            Err(error) => error.to_string(),
        };
        // Apps work without it, so this is only a note in the log of the program.
        let platform = platform.display();
        eprintln!("the start image was not made: {why}. `bareapk prepare {platform}` tells more");
    };
    if let Err(error) = std::thread::Builder::new().name("start image".into()).spawn(work) {
        eprintln!("the start image was not made: {error}");
    }
}

/// Runs a program that does not end with this one. It gets no stream of this program, because whoever reads one waits for the
/// end of all that have it.
fn apart(command: &mut Command) -> std::io::Result<ExitStatus> {
    command.stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    keep_streams()?;
    command.status()
}

/// A new process on Windows gets each handle that can be inherited, and those of the standard streams can.
#[cfg(windows)]
fn keep_streams() -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

    let (input, output, errors) = (std::io::stdin(), std::io::stdout(), std::io::stderr());
    for handle in [input.as_raw_handle(), output.as_raw_handle(), errors.as_raw_handle()] {
        // SAFETY: the streams stay open. A program without one of them has no handle here.
        if !handle.is_null() && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Makes the image after a platform was installed.
pub fn after_setup(program: &Path, platform: &Path) -> Result<()> {
    if !bareapk_framework::USES_START_IMAGE {
        return Ok(());
    }
    let failed = |why: String| {
        let text =
            format!("the platform is installed, but its start image was not made: {why}. Apps start slower");
        Failure::new(FailureKind::Internal, text)
    };
    let status = command(program, platform).status().map_err(|e| failed(e.to_string()))?;
    if status.success() { Ok(()) } else { Err(failed(status.to_string())) }
}
