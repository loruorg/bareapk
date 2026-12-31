//! What a controller sees of the views of an app. It needs the platform and the small apps of `cargo xtask app-fixtures`.

mod common;

use std::time::Duration;

use common::{begin, start, until};

#[test]
fn an_app_that_paints_its_widgets_describes_them() {
    let Some(session) = start("painted", "desc=Count 0") else { return };
    session.app.find("desc=Count 0").unwrap().unwrap().tap().unwrap();
    until("the button counts the tap", || session.app.find("desc=Count 1").unwrap().is_some());
}

#[test]
fn an_app_answers_from_its_start_on() {
    let Some(session) = begin("painted") else { return };
    assert_eq!(session.app.screenshot().unwrap()[1..4], *b"PNG");
    let Some(session) = begin("painted") else { return };
    session.app.wait_for("desc=Count 0", Duration::from_secs(30)).unwrap().tap().unwrap();
    session.app.wait_for("desc=Count 1", Duration::from_secs(5)).unwrap();
}
