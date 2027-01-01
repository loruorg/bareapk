//! The processes of isolated services. Each has a user without rights and without files.

use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_apk::manifest::{Component, attr};
use bareapk_os::Actor;
use bareapk_vm::{Env, Ref, Thrown};

use super::another;
use crate::app::InstalledApp;
use crate::java;
use crate::session::Session;

/// `ServiceInfo.FLAG_ISOLATED_PROCESS`.
const ISOLATED: i32 = 0x2;
/// `ServiceInfo.FLAG_ALLOW_SHARED_ISOLATED_PROCESS`.
const MAY_SHARE: i32 = 0x10;
/// `Process.FIRST_ISOLATED_UID`, and how many there are.
const FIRST_ISOLATED: u32 = 99_000;
const ISOLATED_USERS: u32 = 1000;

/// What somebody wants who binds an isolated service.
#[derive(Clone, Copy, Default)]
pub(crate) struct Cell<'a> {
    /// The name of the instance.
    pub instance: Option<&'a str>,
    /// All services with the same instance have one process, see `Context.BIND_SHARED_ISOLATED_PROCESS`.
    pub is_shared: bool,
}

pub(super) fn wants_isolation(service: &Component) -> bool {
    service.attributes.bool(attr::ISOLATED_PROCESS).unwrap_or(false)
}

/// An isolated service has a process for itself, and one more for each instance that somebody names.
fn name_of(process: &str, class: &str, instance: Option<&str>) -> String {
    let instance = instance.map(|name| format!(":{name}")).unwrap_or_default();
    format!("{process}:{class}{instance}")
}

/// The begin of the names of processes that several isolated services have together. They belong to the package that binds.
fn shared_by(package: &str) -> String {
    format!("{package}:ishared:")
}

/// The user of a new process, when that is not the user of the app: one that has no rights and no files.
pub(super) fn user_for(app: &InstalledApp, process: &str) -> Option<Actor> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let manifest = &app.manifest;
    let is_its = |service: &Component| {
        let rest = process.strip_prefix(&name_of(&service.process, &service.name, None));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    };
    let mut parts = manifest.services.iter().chain(&manifest.activities);
    let is_shared =
        process.starts_with(&shared_by(app.package())) && !parts.any(|part| part.process == process);
    let mut isolated = manifest.services.iter().filter(|service| wants_isolation(service));
    (is_shared || isolated.any(is_its)).then(|| {
        let uid = FIRST_ISOLATED + NEXT.fetch_add(1, Ordering::Relaxed) % ISOLATED_USERS;
        Actor { uid, gid: uid, groups: &[] }
    })
}

/// The process that a service has to run in, if that is another one than this and can have a runtime of its own.
pub(crate) fn elsewhere_for_service(
    env: &Env,
    session: &Session,
    info: Ref,
    cell: Cell<'_>,
) -> Result<Option<String>, Thrown> {
    let text = |name: &str| java::text_field(env, info, name).map(Option::unwrap_or_default);
    let (process, class) = (text("processName")?, text("name")?);
    let flags: i32 = env.field(info, "flags")?;
    let is_isolated = flags & ISOLATED != 0;
    if let Some(instance) = cell.instance.filter(|_| !is_isolated) {
        let text = format!(
            "Can't use instance name '{instance}' with non-isolated non-sdk sandbox service '{class}'"
        );
        return Err(env.throw_argument(&text));
    }
    if cell.is_shared {
        let why = match (is_isolated, flags & MAY_SHARE != 0) {
            (false, _) => "is not an isolatedProcess",
            // Android has both spaces.
            (true, false) => "has not set the allowSharedIsolatedProcess  attribute.",
            (true, true) => "",
        };
        if !why.is_empty() {
            let name = format!("ComponentInfo{{{}/{class}}}", text("packageName")?);
            let text = format!("BIND_SHARED_ISOLATED_PROCESS failed, {name} {why}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        let Some(instance) = cell.instance else {
            let text = "instanceName must be provided for binding a service into a shared isolated process.";
            return Err(env.throw_argument(text));
        };
        return Ok(another(session, shared_by(session.app.package()) + instance));
    }
    let process = if is_isolated { name_of(&process, &class, cell.instance) } else { process };
    Ok(another(session, process))
}
