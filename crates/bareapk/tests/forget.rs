//! What sessions make out of an app. It goes when a program says that the app is gone. It needs the platform and the small apps of
//! `cargo xtask app-fixtures`.

mod common;

use std::time::Duration;

use bareapk::{FailureKind, Runtime};

#[test]
fn a_removed_app_leaves_nothing() {
    let Some(apk) = common::apk("hello") else { return };
    let Some(common::Session { app, _folder }) = common::start("hello", "id=open") else { return };
    let runtime = Runtime::in_folder(_folder.path()).unwrap();
    let folders = || std::fs::read_dir(_folder.path().join("apps")).unwrap().count();
    assert_eq!(folders(), 1);
    assert_eq!(runtime.forget(&apk).unwrap_err().kind, FailureKind::InvalidRequest);
    app.stop().unwrap();
    common::until("nobody has the files", || runtime.forget(&apk).is_ok());
    assert_eq!(folders(), 0);
    assert!(_folder.path().join("profiles").exists());
}

/// A developer builds an app again while the one before runs.
#[test]
fn an_app_stays_when_its_file_is_written_again() {
    let Some(apk) = common::apk("programs") else { return };
    let folder = tempfile::tempdir().unwrap();
    let own = folder.path().join("own.apk");
    std::fs::copy(&apk, &own).unwrap();
    let Some(common::Session { app, _folder }) = common::begin_with(&own, 320) else { return };
    let size = || {
        let command = "cat $(pm path com.bareapk.programs | cut -d : -f 2) | wc -c";
        app.shell(command).map(|(_, text)| text.trim().to_owned())
    };
    let before = std::fs::metadata(&apk).unwrap().len().to_string();
    common::until("the app runs", || size().is_ok_and(|size| size == before));
    std::fs::write(&own, b"").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(size().unwrap(), before);
    assert!(app.frame().is_some() && app.exit_reason().is_none());
}
