//! A session with the platform folder that `BAREAPK_IMAGE` names, for tests that run guest programs.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_native::{Abi, Process, Start, Thread};
use bareapk_os::{AndroidLayout, Os, OsConfig};

pub struct Session {
    pub os: Arc<Os>,
    pub process: Arc<Process>,
    pub main: Thread,
    pub dir: Folder,
}

/// Removes the folder of the session at its end.
pub struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn image() -> Option<PathBuf> {
    let image = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from);
    if image.is_none() {
        eprintln!("SKIPPED: set BAREAPK_IMAGE to the platform folder to run this test");
    }
    image
}

/// The same when it has the libraries for a processor type that this host can run.
pub fn image_for(abi: Abi) -> Option<PathBuf> {
    let image = image()?;
    if !bareapk_native::engine::runs(abi) {
        eprintln!("SKIPPED: this computer cannot run {}", abi.name());
        return None;
    }
    if !image.join("lib").join(abi.name()).is_dir() {
        eprintln!("SKIPPED: the platform folder has no libraries for {}", abi.name());
        return None;
    }
    Some(image)
}

pub const PACKAGE: &str = "org.example";
/// The folder of the app in the guest.
pub const APP: &str = "/data/app/~~test==/org.example-test==";

/// The kernel of a session. `apks` are files that the guest sees in the folder of the app.
pub fn kernel(apks: Vec<(String, PathBuf)>) -> Option<(Arc<Os>, Folder)> {
    kernel_for(Abi::Arm64, apks)
}

pub fn kernel_for(abi: Abi, apks: Vec<(String, PathBuf)>) -> Option<(Arc<Os>, Folder)> {
    let image = image_for(abi)?;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bareapk-native-{}-{n}", std::process::id()));
    let layout = AndroidLayout {
        image,
        profile: dir.clone(),
        package: PACKAGE.into(),
        app_dir: APP.into(),
        apks,
        abi: abi.name().into(),
    };
    let os = Os::new(OsConfig::android(&layout).unwrap()).unwrap();
    os.set_property("ro.build.version.sdk", "34").unwrap();
    Some((os, Folder(dir)))
}

/// The same with a guest process whose main thread is the calling one.
pub fn start(apks: Vec<(String, PathBuf)>, start: &Start) -> Option<Session> {
    let (os, dir) = kernel_for(start.abi, apks)?;
    let process = Process::start(os.clone(), start).unwrap_or_else(|e| panic!("{e}"));
    let main = process.attach().unwrap();
    Some(Session { os, process, main, dir })
}
