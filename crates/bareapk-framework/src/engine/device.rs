//! The device behind the shell while its app can be replaced: every question goes to the process that runs now.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, UNIX_EPOCH};

use bareapk_apk::bundle::{Bundle, Part};
use bareapk_apk::manifest::attr::LABEL;
use bareapk_apk::manifest::{Manifest, Permission};
use bareapk_apk::res::{ApkAssets, AssetManager, Usage};
use bareapk_apk::sign::{self, Signature};
use bareapk_control::{Engine, Failure, LogLevel, LogLine, Payload, Reply, Request};
use bareapk_os::{Errno, Fd, Os};
use bareapk_shell::{
    ActivityState, App as AppInfo, Content, Device, Executable, Film, FilmSize, Report, Row, Stopper, Tasks,
    Tests as Asked,
};

use super::Runtime;
use super::again::App;
use crate::app::InstalledApp;
use crate::beside;
use crate::files;
use crate::image::Image;
use crate::instrument::Tests;
use crate::services::activity::loading;
use crate::services::package::news;
use crate::session::{Other, Prepared, Update};

/// Folder in the profile with the files of updates.
const UPDATES: &str = "updates";

/// If a new version comes from those who made the present one. A key that was changed names the keys before it.
fn is_from_same(old: &Signature, new: &Signature) -> bool {
    let keys = |s: &Signature| -> Vec<_> { s.signers.iter().filter_map(|c| c.first().cloned()).collect() };
    let (before, now) = (keys(old), keys(new));
    let all_in = |some: &[_], all: &[_]| some.iter().all(|k| all.contains(k));
    (all_in(&before, &now) && all_in(&now, &before)) || (!before.is_empty() && all_in(&before, &new.lineage))
}

/// If a version may be installed, in the place of `old` if there is one. An error is the reason of the package manager against
/// it.
fn check(own: &Runtime, base: &Part, old: Option<&InstalledApp>, downgrade: bool) -> Result<(), String> {
    let api = own.session.device.api;
    if base.min_sdk > api as i32 {
        return Err(format!(
            "INSTALL_FAILED_OLDER_SDK: Requires newer sdk version #{} (current version is #{api})",
            base.min_sdk
        ));
    }
    let Some(app) = old else { return Ok(()) };
    let present = app.manifest.version_code;
    let may_go_back = downgrade || app.manifest.application.debuggable;
    if i64::from(base.version_code as u32) < present && !may_go_back {
        return Err(format!(
            "INSTALL_FAILED_VERSION_DOWNGRADE: Downgrade detected: Update version code {} is older than current {present}",
            base.version_code
        ));
    }
    let fits = match (&app.signature, sign::signers(&base.archive, api)) {
        (Some(old), Ok(new)) => is_from_same(old, &new),
        (Some(_), Err(e)) => {
            return Err(format!("INSTALL_PARSE_FAILED_NO_CERTIFICATES: {e}"));
        }
        // Builds without a signature run here too.
        (None, _) => true,
    };
    if !fits {
        return Err(format!(
            "INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package {} signatures do not match newer version; ignoring!",
            app.package()
        ));
    }
    Ok(())
}

/// Copies files of the device to a new folder in the profile.
fn keep(own: &Runtime, apks: &[String]) -> std::io::Result<Vec<PathBuf>> {
    let all = own.session.options.profile.join(UPDATES);
    if let Ok(entries) = std::fs::read_dir(&all) {
        let used = |folder: &Path| own.session.options.apks.iter().any(|f| f.starts_with(folder));
        for folder in entries.flatten().map(|e| e.path()).filter(|f| !used(f)) {
            // The process before can hold its files open. They go the next time.
            let _ = std::fs::remove_dir_all(folder);
        }
    }
    let folder = all.join(UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis()).to_string());
    std::fs::create_dir_all(&folder)?;
    let os = own.vm.os();
    apks.iter()
        .map(|path| {
            let to = folder.join(path.rsplit('/').next().unwrap_or(path));
            match os.host_path(path.as_str()) {
                Some(from) => std::fs::copy(from, &to).map(drop)?,
                None => {
                    let failed = |e: bareapk_os::Errno| std::io::Error::other(e.message().to_owned());
                    std::fs::write(&to, files::read(os, path).map_err(failed)?)?;
                }
            }
            Ok(to)
        })
        .collect()
}

/// If a package defines permissions or groups that belong to somebody with another key, or a permission for a group that nobody
/// has.
fn check_permissions(own: &Runtime, base: &Part, new: &Manifest) -> Result<(), String> {
    /// Since Android 12 the rules for groups hold, too.
    const ANDROID_12: i32 = 31;
    let signature = sign::signers(&base.archive, own.session.device.api).ok();
    let others: Vec<_> =
        own.session.packages().into_iter().filter(|other| other.package() != new.package).collect();
    let is_foreign = |other: &InstalledApp| match (&other.signature, &signature) {
        (Some(other), Some(own)) => !is_from_same(other, own),
        _ => false,
    };
    let owner = |name: &str, list: fn(&Manifest) -> &[Permission]| {
        let has = |other: &&Arc<InstalledApp>| list(&other.manifest).iter().any(|p| p.name == name);
        others.iter().find(has)
    };
    let package = &new.package;
    for permission in &new.defined_permissions {
        let name = &permission.name;
        if let Some(other) = owner(name, |m| &m.defined_permissions).filter(|other| is_foreign(other)) {
            return Err(format!(
                "INSTALL_FAILED_DUPLICATE_PERMISSION: Package {package} attempting to redeclare permission {name} already owned by {}",
                other.package()
            ));
        }
    }
    if new.target_sdk < ANDROID_12 {
        return Ok(());
    }
    for group in &new.permission_groups {
        let name = &group.name;
        if let Some(other) = owner(name, |m| &m.permission_groups).filter(|other| is_foreign(other)) {
            return Err(format!(
                "INSTALL_FAILED_DUPLICATE_PERMISSION_GROUP: Package {package} attempting to redeclare permission group {name} already owned by {}",
                other.package()
            ));
        }
    }
    let is_known = |group: &str| {
        group.starts_with("android.permission-group.")
            || new.permission_groups.iter().any(|own| own.name == group)
            || owner(group, |m| &m.permission_groups).is_some()
    };
    for permission in &new.defined_permissions {
        if let Some(group) = permission.group.as_deref().filter(|group| !is_known(group)) {
            return Err(format!(
                "INSTALL_FAILED_BAD_PERMISSION_GROUP: Package {package} attempting to declare permission {} in non-existing group {group}",
                permission.name
            ));
        }
    }
    Ok(())
}

fn manifest_of(base: &Part) -> Option<Manifest> {
    let mut assets = AssetManager::new();
    let own = ApkAssets::from_archive(base.archive.clone(), None, Usage::default());
    assets.set_apks(vec![Arc::new(own.ok()?)]);
    Manifest::read(&mut assets, 0).ok()
}

/// Checks another version of the app, or another app, and keeps its files in the profile.
pub(super) fn prepare(own: &Runtime, apks: &[String], downgrade: bool) -> Result<Prepared, String> {
    let files = keep(own, apks).map_err(|e| format!("INSTALL_FAILED_INSUFFICIENT_STORAGE: {e}"))?;
    let bundle = Bundle::open(&files).map_err(|e| format!("INSTALL_PARSE_FAILED_NOT_APK: {e}"))?;
    let base = bundle.parts.iter().find(|p| p.split.is_none());
    let base = base.ok_or("INSTALL_FAILED_INVALID_APK: the base APK is missing")?;
    check(own, base, own.session.package(&base.package).as_deref(), downgrade)?;
    // Without texts there is a number, or the package.
    let manifest = manifest_of(base);
    if let Some(manifest) = &manifest {
        check_permissions(own, base, manifest)?;
    }
    if base.package != own.session.app.package() {
        let label = manifest.and_then(|m| m.application.attributes.text(LABEL));
        let label = label.unwrap_or_else(|| base.package.clone());
        return Ok(Prepared::Other(Other { files, package: base.package.clone(), label }));
    }
    let version = manifest.and_then(|m| m.version_name).unwrap_or_else(|| base.version_code.to_string());
    Ok(Prepared::Update(Update { files, version }))
}

impl App {
    /// Installs a package beside the app. The app goes on, unless code of an older version of the package has run in it.
    fn install_beside(&self, new: &Other) -> Result<(), String> {
        if new.package == crate::system::PACKAGE {
            return Err("INSTALL_FAILED_DUPLICATE_PACKAGE: android is the system itself".into());
        }
        let own = self.runtime();
        let options = &own.session.options;
        // Tools install their packages with every permission.
        beside::keep(&options.profile, &new.package, &new.files, true)?;
        if own.session.tests.is_some() || loading::is_loaded(&own.vm, &new.package) {
            return self.restart(&own.session);
        }
        let replaces = own.session.package(&new.package).is_some();
        take_in(&own, &new.package)?;
        let package = new.package.clone();
        // An app that has not started yet has nobody who listens.
        let _ = own.on_main(move |env| news::added(env, &package, replaces));
        Ok(())
    }
}

/// Shows a package of the profile to the app that runs.
fn take_in(own: &Runtime, package: &str) -> Result<(), String> {
    let fail = |e: Failure| format!("INSTALL_FAILED_INVALID_APK: {}", e.message);
    let options = &own.session.options;
    let image = Image::open(&options.image).map_err(fail)?;
    let config = own.session.device.state().config(image.api);
    let app = beside::read(&options.profile, package, &image, &config, own.vm.os()).map_err(fail)?;
    own.session.add_package(app);
    Ok(())
}

/// Installs a package for tests that run in this process.
pub(super) fn install_for_tests(own: &Runtime, apks: &[String], grant: bool) -> Result<(), String> {
    match prepare(own, apks, false)? {
        Prepared::Other(new) => install_here(own, &new, grant),
        Prepared::Update(_) => {
            Err("INSTALL_FAILED_INTERNAL_ERROR: tests cannot replace the package that they run in".into())
        }
    }
}

/// Installs a package beside the app. The process goes on, so nothing that runs in it can be replaced.
pub(crate) fn install_here(own: &Runtime, new: &Other, grant: bool) -> Result<(), String> {
    let done = if new.package == crate::system::PACKAGE || loading::is_loaded(&own.vm, &new.package) {
        Err(format!("INSTALL_FAILED_INTERNAL_ERROR: code of {} runs in this process", new.package))
    } else {
        beside::keep(&own.session.options.profile, &new.package, &new.files, grant)
            .and_then(|()| take_in(own, &new.package))
    };
    if let Some(folder) = new.files.first().and_then(|f| f.parent()) {
        // The package has its own copies now.
        let _ = std::fs::remove_dir_all(folder);
    }
    done
}

/// Tells the apps of the session that a package is gone. One that has no main thread yet has nobody who listens.
pub(super) fn tell_removed(own: &Runtime, package: &str) -> Result<(), String> {
    let package = package.to_owned();
    let _ = own.on_main(move |env| news::removed(env, &package));
    Ok(())
}

/// Takes a package away that was installed beside the app, with its data. Its code goes on when some of it runs.
pub(crate) fn uninstall(own: &Runtime, package: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("DELETE_FAILED_INTERNAL_ERROR: {e}");
    own.session.remove_package(package);
    if beside::remove(&own.session.options.profile, package).map_err(fail)? {
        Ok(())
    } else {
        Err("not installed for 0".into())
    }
}

impl Device for App {
    fn tasks(&self) -> Tasks {
        App::tasks(self)
    }

    fn film(&self, size: FilmSize, file: Option<Fd>) -> Result<Box<dyn Film>, String> {
        Device::film(&self.runtime(), size, file)
    }

    fn execute(&self, program: Executable, stopper: &Stopper) -> Result<i32, Errno> {
        Device::execute(&self.runtime(), program, stopper)
    }

    fn log_stacks(&self) {
        Device::log_stacks(&self.runtime());
    }

    fn os(&self) -> Arc<Os> {
        self.runtime().vm.os().clone()
    }

    fn ask(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        self.handle(request)
    }

    fn app(&self) -> AppInfo {
        Device::app(&self.runtime())
    }

    fn activities(&self) -> Vec<ActivityState> {
        Device::activities(&self.runtime())
    }

    fn services(&self) -> Vec<String> {
        Device::services(&self.runtime())
    }

    fn settings(&self, table: &str) -> Vec<(String, String)> {
        self.runtime().settings(table)
    }

    fn set_setting(&self, table: &str, name: &str, value: Option<&str>) {
        self.runtime().set_setting(table, name, value);
    }

    fn app_op(&self, package: &str, op: &str, mode: Option<&str>) -> Result<String, String> {
        Device::app_op(&self.runtime(), package, op, mode)
    }

    fn command(&self, service: &str, words: &[String]) -> Result<String, String> {
        Device::command(&self.runtime(), service, words)
    }

    fn reset_app_ops(&self, package: Option<&str>) {
        Device::reset_app_ops(&self.runtime(), package);
    }

    fn features(&self) -> Vec<String> {
        Device::features(&self.runtime())
    }

    fn keyboards(&self) -> Vec<String> {
        Device::keyboards(&self.runtime())
    }

    fn reset_keyboard(&self) {
        Device::reset_keyboard(&self.runtime());
    }

    fn logs(&self, after: u64, wait: Duration) -> Vec<(u64, LogLine)> {
        self.runtime().logs(after, wait)
    }

    fn log(&self, level: LogLevel, tag: &str, text: &str) {
        self.runtime().log(level, tag, text);
    }

    fn processes_with_java(&self) -> Vec<i32> {
        self.runtime().processes_with_java()
    }

    fn debug(&self, pid: i32, from: Box<dyn Read + Send>, to: Box<dyn Write + Send>) -> io::Result<()> {
        self.runtime().debug(pid, from, to)
    }

    fn clear_logs(&self) {
        Device::clear_logs(&self.runtime());
    }

    fn ignores_orientation(&self) -> bool {
        Device::ignores_orientation(&self.runtime())
    }

    fn ignore_orientation(&self, on: bool) -> Result<(), Failure> {
        Device::ignore_orientation(&self.runtime(), on)
    }

    fn battery(&self) -> (u8, bool) {
        Device::battery(&self.runtime())
    }

    fn content(&self, question: Content) -> Result<Vec<Row>, String> {
        self.runtime().content(question)
    }

    fn databases(&self) -> String {
        self.runtime().databases()
    }

    fn clear_data(&self, package: &str) -> Result<(), String> {
        Device::clear_data(&self.runtime(), package)
    }

    fn set_permission(&self, package: &str, name: &str, granted: bool) -> Result<(), String> {
        Device::set_permission(&self.runtime(), package, name, granted)
    }

    fn packages(&self) -> Vec<AppInfo> {
        Device::packages(&self.runtime())
    }

    fn install(&self, apks: &[String], downgrade: bool, _grant: bool) -> Result<(), String> {
        match prepare(&self.runtime(), apks, downgrade)? {
            Prepared::Update(update) => self.update(update.files),
            Prepared::Other(other) => {
                let done = self.install_beside(&other);
                if let Some(folder) = other.files.first().and_then(|f| f.parent()) {
                    // The package has its own copies now.
                    let _ = std::fs::remove_dir_all(folder);
                }
                done
            }
        }
    }

    fn uninstall(&self, package: &str) -> Result<(), String> {
        let own = self.runtime();
        let is_loaded = loading::is_loaded(&own.vm, package) || own.session.tests.is_some();
        uninstall(&own, package)?;
        if is_loaded { self.restart(&own.session) } else { tell_removed(&own, package) }
    }

    fn instrument(&self, asked: Asked) -> Result<Receiver<Report>, String> {
        let app = self.runtime().session.package(&asked.package);
        let own =
            app.as_ref().and_then(|a| a.manifest.instrumentation.iter().find(|i| i.name == asked.class));
        let target = own.ok_or("there are no such tests")?.target_package.clone();
        if self.runtime().session.package(&target).is_none() {
            return Err(format!("the package {target}, which the tests are for, is not installed"));
        }
        let (tell, told) = channel();
        self.test(Tests::new(asked, target, tell))?;
        Ok(told)
    }
}
