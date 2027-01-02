//! A developer builds an app again while the one before runs.

mod common;

use std::time::Duration;

#[test]
fn an_app_stays_when_its_file_is_written_again() {
    let Some(apk) = common::apk("programs") else { return };
    let folder = tempfile::tempdir().unwrap();
    let own = folder.path().join("own.apk");
    std::fs::copy(&apk, &own).unwrap();
    let Some(session) = common::begin_with(&own, 320) else { return };
    let size = || {
        let path = "$(pm path com.bareapk.programs | cut -d : -f 2)";
        session.app.shell(&format!("cat {path} | wc -c")).map(|(_, text)| text.trim().to_owned())
    };
    let before = std::fs::metadata(&apk).unwrap().len().to_string();
    common::until("the app runs", || size().is_ok_and(|size| size == before));
    std::fs::write(&own, b"").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(size().unwrap(), before);
    assert!(session.app.frame().is_some() && session.app.exit_reason().is_none());
}
