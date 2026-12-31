//! The device behind the shell while its app can be replaced: every question goes to the process that runs now.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use bareapk_apk::bundle::{Bundle, Part};
use bareapk_apk::manifest::Manifest;
use bareapk_apk::res::{ApkAssets, AssetManager, Usage};
use bareapk_apk::sign::{self, Signature};
use bareapk_control::{Engine, Failure, LogLevel, LogLine, Payload, Reply, Request};
use bareapk_os::Os;
use bareapk_shell::{ActivityState, App as AppInfo, Content, Device, Row};

use super::Runtime;
use super::again::App;
use crate::files;
use crate::session::Update;

/// Folder in the profile with the files of updates.
const UPDATES: &str = "updates";

/// If a new version comes from those who made the present one. A key that was changed names the keys before it.
fn is_from_same(old: &Signature, new: &Signature) -> bool {
    let keys = |s: &Signature| -> Vec<_> { s.signers.iter().filter_map(|c| c.first().cloned()).collect() };
    let (before, now) = (keys(old), keys(new));
    let all_in = |some: &[_], all: &[_]| some.iter().all(|k| all.contains(k));
    (all_in(&before, &now) && all_in(&now, &before)) || (!before.is_empty() && all_in(&before, &new.lineage))
}

/// The base of an update that may take the place of the app. An error is the reason of the package manager against it.
fn check<'a>(own: &Runtime, bundle: &'a Bundle, downgrade: bool) -> Result<&'a Part, String> {
    let (app, api) = (&own.session.app, own.session.device.api);
    let base = bundle.parts.iter().find(|p| p.split.is_none());
    let base = base.ok_or("INSTALL_FAILED_INVALID_APK: the base APK is missing")?;
    if base.package != app.package() {
        return Err(format!(
            "INSTALL_FAILED_INVALID_APK: this device runs only {}. Start {} as an app of its own",
            app.package(),
            base.package
        ));
    }
    if base.min_sdk > api as i32 {
        return Err(format!(
            "INSTALL_FAILED_OLDER_SDK: Requires newer sdk version #{} (current version is #{api})",
            base.min_sdk
        ));
    }
    let present = app.manifest.version_code;
    if i64::from(base.version_code as u32) < present && !downgrade && !Device::app(own).debuggable {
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
    Ok(base)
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

/// The name of a version, or its number when it has none.
fn version_of(base: &Part) -> String {
    let mut assets = AssetManager::new();
    let own = ApkAssets::from_archive(base.archive.clone(), None, Usage::default());
    let name = own.ok().and_then(|own| {
        assets.set_apks(vec![Arc::new(own)]);
        Manifest::read(&mut assets, 0).ok()?.version_name
    });
    name.unwrap_or_else(|| base.version_code.to_string())
}

/// Checks another version of the app and keeps its files in the profile.
pub(super) fn prepare(own: &Runtime, apks: &[String], downgrade: bool) -> Result<Update, String> {
    let files = keep(own, apks).map_err(|e| format!("INSTALL_FAILED_INSUFFICIENT_STORAGE: {e}"))?;
    let bundle = Bundle::open(&files).map_err(|e| format!("INSTALL_PARSE_FAILED_NOT_APK: {e}"))?;
    let version = version_of(check(own, &bundle, downgrade)?);
    Ok(Update { files, version })
}

impl Device for App {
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

    fn battery(&self) -> (u8, bool) {
        Device::battery(&self.runtime())
    }

    fn content(&self, question: Content) -> Result<Vec<Row>, String> {
        self.runtime().content(question)
    }

    fn clear_data(&self) -> Result<(), String> {
        self.runtime().clear_data()
    }

    fn install(&self, apks: &[String], downgrade: bool) -> Result<(), String> {
        self.update(prepare(&self.runtime(), apks, downgrade)?.files)
    }
}
