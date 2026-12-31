//! Makes the start image of a platform, which lets apps start faster and share memory, and the image of an app for its next
//! start.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub use bareapk_framework::Addresses;

use crate::{Failure, FailureKind, Result};

/// The work takes a processor for some seconds. An app that has no picture yet needs it more, but some never have one.
const AT_MOST: Duration = Duration::from_secs(8);
/// What an app does after its first picture also belongs to its start, until it was quiet for this time.
const SETTLED: Duration = Duration::from_secs(1);
/// An app with an animation is never quiet, so the wait ends after so many of these times.
const TIMES: usize = 8;
/// Times between later looks for code that the session had to compile.
const LATER: [Duration; 2] = [Duration::from_secs(9), Duration::from_secs(50)];

/// What the `prepare` command does. The image belongs to this program, so another one does not find it. The result says what
/// was made, and it is None if there was nothing to do.
pub fn run(platform: &Path, addresses: Addresses) -> Result<Option<String>> {
    let made = bareapk_framework::make_start_image(platform, None, addresses)?;
    Ok(made.map(|made| {
        let size = made.class_bytes + made.table_bytes + made.heap_bytes;
        format!("Prepared {} classes, {} MB", made.classes, size >> 20)
    }))
}

/// Makes the image of an app for its next sessions. `plan` is the file that [`make_after_start`] writes, and the result gets its
/// place next to it.
pub fn run_for_app(platform: &Path, plan: &Path, addresses: Addresses) -> Result<String> {
    let text = std::fs::read_to_string(plan)
        .map_err(|e| Failure::new(FailureKind::NotFound, format!("cannot read {}: {e}", plan.display())))?;
    let to = plan.with_extension("classes");
    let made = bareapk_framework::make_app_image(platform, &text, &to, addresses)?;
    Ok(format!("Prepared {} classes, {} KB", made.classes, made.bytes >> 10))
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

/// Lets another process make what the app has started without: the start image for the next app, or the image of this app for
/// its next start. That process goes on when the app ends, so also a short run leaves an image.
pub(crate) fn make_after_start(platform: PathBuf, app: &Arc<bareapk_framework::App>) {
    let runtime = app.runtime();
    let app = Arc::downgrade(app);
    let work = move || {
        runtime.wait_for_picture(AT_MOST);
        let (has_start_image, addresses) = (runtime.has_start_image(), runtime.addresses());
        drop(runtime);
        let made = if has_start_image {
            make_for_app(&platform, &app, addresses)
        } else {
            make(&platform, None, addresses)
        };
        // Apps work without it, so this is only a note in the log of the program.
        if let Err(why) = made {
            eprintln!("the next start will not be faster: {why}");
        }
    };
    if let Err(error) = std::thread::Builder::new().name("prepare".into()).spawn(work) {
        eprintln!("the next start will not be faster: {error}");
    }
}

/// Writes the list of the pages that this start has needed. A start that goes on with a new image needs other ones, so this is
/// for one that has its image, or that gets none.
fn keep_pages(app: &bareapk_framework::App) {
    if let Err(error) = app.runtime().keep_pages() {
        eprintln!("the next start will not be faster: no list of pages: {error}");
    }
}

/// Makes the image of an app that still runs, once in a session at most.
fn make_for_app(
    platform: &Path,
    app: &Weak<bareapk_framework::App>,
    addresses: Addresses,
) -> std::result::Result<(), String> {
    let mut plan = None;
    // The first answer is about everything before the picture.
    if let Some(running) = app.upgrade() {
        running.runtime().is_quiet();
    }
    for time in 1..=TIMES {
        std::thread::sleep(SETTLED);
        let Some(running) = app.upgrade() else { return Ok(()) };
        if time == 1 && running.runtime().has_app_image() {
            keep_pages(&running);
        }
        if running.runtime().is_quiet() || time == TIMES {
            plan = running.runtime().plan_app_image();
            if plan.is_none() {
                keep_pages(&running);
            }
            break;
        }
    }
    for time in LATER {
        if plan.is_none() {
            std::thread::sleep(time);
            let Some(running) = app.upgrade() else { return Ok(()) };
            plan = running.runtime().plan_more_code();
        }
    }
    let Some((plan, to)) = plan else { return Ok(()) };
    let file = to.with_extension("plan");
    let write = || {
        std::fs::create_dir_all(to.parent().unwrap_or(Path::new(".")))?;
        std::fs::write(&file, plan)
    };
    write().map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    make(platform, Some(&file), addresses)
}

fn make(platform: &Path, plan: Option<&Path>, addresses: Addresses) -> std::result::Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = command(&program, platform);
    let mut by_hand = format!("bareapk prepare {}", platform.display());
    if let Some(plan) = plan {
        command.arg("--app").arg(plan);
        by_hand += &format!(" --app {}", plan.display());
    }
    if addresses == Addresses::Bits32 {
        command.arg("--small");
        by_hand += " --small";
    }
    let status = apart(&mut command).map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("{status}. `{by_hand}` tells more")) }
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
