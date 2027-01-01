//! `am force-stop` and what else ends one app of a device that goes on.

use std::time::{Duration, Instant};

use bareapk_vm::{Env, Thrown};

use super::Runtime;
use crate::services::activity::{loading, stop};

/// How long an app may take to end.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

/// If the process ends with a package. Tests and tools have the process while they run, and other packages share it.
pub(super) fn ends_process(own: &Runtime, package: &str) -> bool {
    package == own.session.app.package() && !own.session.has_tests()
}

/// Ends a package inside of the process that runs. Nothing happens to one that does not run.
pub(super) fn inside(own: &Runtime, package: &str) -> Result<(), String> {
    if own.session.tests().is_some_and(|t| t.package == package || t.target == package) {
        // The end of the process tells whoever waits for the tests.
        return own.session.restart();
    }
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
