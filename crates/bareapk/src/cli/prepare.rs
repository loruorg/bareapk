//! Makes the start image of a platform, which lets apps start faster and share memory.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use bareapk::{Failure, FailureKind, Result};
use bareapk_control::{Engine, EngineHost, SessionOptions};

/// The work takes a processor for some seconds. An app that has just started needs it more.
const LATER: Duration = Duration::from_secs(8);

/// What the `prepare` command does. The image belongs to this program, so another one does not find it.
pub fn run(platform: &Path) -> Result<ExitCode> {
    if let Some(made) = bareapk_framework::make_start_image(platform, None)? {
        let size = made.class_bytes + made.table_bytes + made.heap_bytes;
        println!("Prepared {} classes, {} MB", made.classes, size >> 20);
    }
    Ok(ExitCode::SUCCESS)
}

/// The same in a process of the program that runs the sessions.
pub fn command(program: &Path, platform: &Path) -> Command {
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

/// Starts an app. If there is no start image yet, another process makes one a little later, and the next app uses it.
pub fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure> {
    let platform = options.image.clone();
    let engine = bareapk_framework::Runtime::start(options, host)?;
    if !engine.has_start_image() {
        make_later(platform);
    }
    Ok(Arc::new(engine))
}

fn make_later(platform: PathBuf) {
    let work = move || {
        std::thread::sleep(LATER);
        let made = std::env::current_exe().and_then(|program| command(&program, &platform).status());
        match made {
            Ok(status) if status.success() => {}
            // Apps work without it, so this is only a note in the log of the program.
            Ok(status) => eprintln!("the start image was not made: {status}"),
            Err(error) => eprintln!("the start image was not made: {error}"),
        }
    };
    if let Err(error) = std::thread::Builder::new().name("start image".into()).spawn(work) {
        eprintln!("the start image was not made: {error}");
    }
}

/// Makes the image after a platform was installed.
pub fn after_setup(program: &Path, platform: &Path) -> Result<()> {
    let failed = |why: String| {
        let text =
            format!("the platform is installed, but its start image was not made: {why}. Apps start slower");
        Failure::new(FailureKind::Internal, text)
    };
    let status = command(program, platform).status().map_err(|e| failed(e.to_string()))?;
    if status.success() { Ok(()) } else { Err(failed(status.to_string())) }
}
