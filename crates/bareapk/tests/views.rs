//! What a controller sees of the views of an app. It needs the platform and the small apps of `cargo xtask app-fixtures`.

mod common;

use common::{start, until};

#[test]
fn an_app_that_paints_its_widgets_describes_them() {
    let Some(session) = start("painted", "desc=Count 0") else { return };
    session.app.find("desc=Count 0").unwrap().unwrap().tap().unwrap();
    until("the button counts the tap", || session.app.find("desc=Count 1").unwrap().is_some());
}
