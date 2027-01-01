//! What a process beside the first one is for: parts of a package, a tool that controls the device, the home screen, or a program of
//! Java without a package.

use std::sync::Arc;

use bareapk_os::Os;
use bareapk_os::binder::Packed;
use bareapk_shell::JavaProgram;
use parking_lot::Mutex;

use crate::app::InstalledApp;
use crate::instrument::Tests;
use crate::launch::HOME_PROCESS;
use crate::session::Session;

pub(super) enum Kind {
    /// The parts of a package that name the process.
    Parts,
    /// Tests that have their own package as the target.
    Tool {
        tests: Arc<Tests>,
        /// `IUiAutomationConnection` of the first process, until the tool takes it.
        connection: Mutex<Option<Packed>>,
    },
    /// The screens of the system, after the end of the first process.
    Home,
    /// A program of Java that a shell has started. It belongs to no package, so it goes on when one is stopped.
    Program {
        program: Box<JavaProgram>,
        /// The process that has started it, and waits for its end.
        parent: Arc<Os>,
    },
}

impl Kind {
    pub fn of(process: &str) -> Kind {
        if process == HOME_PROCESS { Self::Home } else { Self::Parts }
    }
}

/// The package that a process belongs to. Its `Application` is the first thing that runs there.
pub(super) fn owner_of(session: &Session, process: &str) -> Arc<InstalledApp> {
    let has = |app: &&Arc<InstalledApp>| {
        let all = &app.manifest;
        let parts = all.services.iter().chain(&all.activities).chain(&all.receivers).chain(&all.providers);
        let mut names =
            parts.map(|part| part.process.as_str()).chain([&*all.application.process, app.package()]);
        // An isolated process has the name of the service behind that of the process. One that several services share begins with the
        // package.
        names.any(|name| process.strip_prefix(name).is_some_and(|r| r.is_empty() || r.starts_with(':')))
    };
    session.packages().iter().find(has).unwrap_or(&session.app).clone()
}
