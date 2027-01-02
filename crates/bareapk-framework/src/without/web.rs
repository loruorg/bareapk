//! A build without web pages, as a device whose maker has left them out. The platform asks for the feature
//! `android.software.webview` and tells an app that makes a web view.

use std::fs::File;
use std::path::Path;

use bareapk_vm::{Env, Registry, Vm};

use crate::session::Session;

pub(crate) fn register(_: &mut Registry) {}

pub(crate) fn hold_browser(_: &Path) -> Option<File> {
    None
}

pub(crate) fn end(_: &Vm) {}

pub(crate) fn erase(_: &Path) -> std::io::Result<()> {
    Ok(())
}

pub(crate) fn wait_for_pictures(_: &Vm) -> bool {
    false
}

pub(crate) fn is_drawing(_: &Vm) -> bool {
    false
}

pub(crate) struct StillCursors;

pub(crate) fn hold_cursors(_: &Vm) -> StillCursors {
    StillCursors
}

pub(crate) fn pause(_: &Vm) {}

pub(crate) fn resume(_: &Vm) {}

pub(crate) fn phone_changed(_: &Vm) -> bool {
    false
}

pub(crate) fn moved(_: &Env) {}

/// Nobody asks, because the phone has no package with a web view.
pub(crate) fn package_version(_: &Session) -> (String, i32) {
    Default::default()
}

pub(crate) fn names(_: &Vm) -> Option<(String, String)> {
    None
}

pub(crate) fn network_changed(_: &Vm) -> Result<(), String> {
    Ok(())
}
