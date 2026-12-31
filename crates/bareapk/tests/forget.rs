//! What sessions made out of an app goes when a program says that the app is gone. It needs the platform and the small apps of
//! `cargo xtask app-fixtures`.

mod common;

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
