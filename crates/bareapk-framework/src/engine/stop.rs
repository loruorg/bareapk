//! `am force-stop` and what else ends one app of a device that goes on.

use std::time::{Duration, Instant};

use bareapk_vm::{Env, Thrown};

use super::Runtime;
use crate::processes;
use crate::services::activity::{self, loading, stop};

/// How long an app may take to end.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

/// If another first process follows the end of a package. That would take tests, tools and other packages with it, so then the first
/// one stays.
pub(super) fn ends_process(own: &Runtime, package: &str) -> bool {
    let session = &own.session;
    package == session.app.package() && !session.has_tests() && !session.processes.outlast(session, package)
}

/// Ends a package, and the rest of the session goes on. Nothing happens to one that does not run.
pub(super) fn inside(own: &Runtime, package: &str) -> Result<(), String> {
    if own.session.tests().is_some_and(|t| t.package == package || t.target == package) {
        // The end of the process tells whoever waits for the tests.
        return own.session.restart();
    }
    if processes::can_split(&own.session) { at_once(own, package) } else { in_turn(own, package) }
}

/// Ends all processes of a package, as a phone does. Its code hears nothing of that.
fn at_once(own: &Runtime, package: &str) -> Result<(), String> {
    let (session, all) = (&own.session, &own.session.processes);
    loading::stop(session, package);
    let is_here = package == session.app.package() && !session.is_stopped && !all.only_serves();
    let has_pages = || activity::states(&own.vm).iter().any(|(of, ..)| of == package);
    if !is_here && !has_pages() && !all.packages().iter().any(|of| of == package) {
        return Ok(());
    }
    // The first process before the others, whose end it would answer.
    if is_here && !all.outlives(false) {
        return Err(format!("the process of {package} does not end"));
    }
    all.end_package(package);
    all.wait_for_files(package);
    // The main thread of the first process comes to this when it has left the app.
    on_main(own, package, stop::remove)
}

/// The same where all packages share one process. They end step by step there.
fn in_turn(own: &Runtime, package: &str) -> Result<(), String> {
    if !loading::is_loaded(&own.vm, package) {
        return Ok(());
    }
    on_main(own, package, stop::begin)?;
    let end = Instant::now() + PATIENCE;
    while !on_main(own, package, |env, package| Ok(stop::is_over(env, package)))? {
        if Instant::now() >= end {
            return Err(format!("the activities of {package} do not end"));
        }
        std::thread::sleep(PAUSE);
    }
    on_main(own, package, stop::forget)
}

fn on_main<R: Send + 'static>(
    own: &Runtime,
    package: &str,
    run: fn(&Env, &str) -> Result<R, Thrown>,
) -> Result<R, String> {
    let package = package.to_owned();
    own.on_main(move |env| run(env, &package)).map_err(|e| e.message)
}
