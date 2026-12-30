//! Makes the start image of a platform, which lets apps start faster and share memory, and links the classes of an app for its
//! next start.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::{Failure, FailureKind, Result};

/// The work takes a processor for some seconds. An app that has just started needs it more.
const LATER: Duration = Duration::from_secs(8);

/// What the `prepare` command does. The image belongs to this program, so another one does not find it. The result says what
/// was made, and it is None if there was nothing to do.
pub fn run(platform: &Path) -> Result<Option<String>> {
    let made = bareapk_framework::make_start_image(platform, None)?;
    Ok(made.map(|made| {
        let size = made.class_bytes + made.table_bytes + made.heap_bytes;
        format!("Prepared {} classes, {} MB", made.classes, size >> 20)
    }))
}

/// Links the classes that a session of an app has used, for its next sessions. `plan` is the file that
/// [`app_classes_later`] writes, and the result gets its place next to it.
pub fn run_for_app(platform: &Path, plan: &Path) -> Result<String> {
    let text = std::fs::read_to_string(plan)
        .map_err(|e| Failure::new(FailureKind::NotFound, format!("cannot read {}: {e}", plan.display())))?;
    let count = bareapk_framework::make_app_classes(platform, &text, &plan.with_extension("classes"))?;
    Ok(format!("Linked {count} classes"))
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

/// Lets another process make what the app has started without, a little later: the start image for the next app, or the linked
/// classes for the next start of this one.
pub(crate) fn make_later(platform: PathBuf, app: &Arc<bareapk_framework::App>) {
    // The app can end before.
    let app = Arc::downgrade(app);
    let work = move || {
        std::thread::sleep(LATER);
        // Apps work without it, so this is only a note in the log of the program.
        if let Err(why) = make(&platform, &app) {
            eprintln!("the next start will not be faster: {why}");
        }
    };
    if let Err(error) = std::thread::Builder::new().name("prepare".into()).spawn(work) {
        eprintln!("the next start will not be faster: {error}");
    }
}

fn make(platform: &Path, app: &Weak<bareapk_framework::App>) -> std::result::Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = command(&program, platform);
    let Some(app) = app.upgrade().map(|app| app.runtime()) else { return Ok(()) };
    if app.has_start_image() {
        let Some((plan, to)) = app.plan_app_classes() else { return Ok(()) };
        let file = to.with_extension("plan");
        let write = || {
            std::fs::create_dir_all(to.parent().unwrap_or(Path::new(".")))?;
            std::fs::write(&file, plan)
        };
        write().map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        command.arg("--classes").arg(file);
    }
    drop(app);
    let status = command.status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(status.to_string()) }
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
