//! Compares the Rust side with the classes of the platform in `BAREAPK_IMAGE`.

use std::path::PathBuf;
use std::sync::Arc;

use bareapk_control::{EngineHost, Event, FrameView, SessionOptions};
use bareapk_vm::{Attached, Options, Registry, Vm};

use crate::app::{Chosen, InstalledApp};
use crate::device::Device;
use crate::image::Image;
use crate::session::Session;

struct Silent;

impl EngineHost for Silent {
    fn event(&self, _: Event) {}
    fn present(&self, _: FrameView<'_>) {}
}

/// A runtime with a session for the signed test package, without a running app. `None` when there is no image.
fn runtime() -> Option<Attached> {
    let Ok(image) = std::env::var("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let apk =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bareapk-apk/src/sign/fixtures/v3-verity.zip");
    let profile = std::env::temp_dir().join(format!("bareapk-test-{}", std::process::id()));
    let options = SessionOptions::new(&image, apk, &profile);
    let folder = Image::open(&options.image).unwrap();
    let device = Device::new(&options, folder.api);
    let config = device.state().config(folder.api);
    let chosen = Chosen::open(&options.apks, &profile, &folder, &config).unwrap();
    let app = InstalledApp::install(chosen, &options.apks, &profile, &folder, &config, true).unwrap();
    let os = bareapk_vm::plain_os(image.as_ref(), Vec::new()).unwrap();
    let session = Session::new(
        options,
        Arc::new(Silent),
        app,
        device,
        os.clone(),
        None,
        Arc::new(crate::timeline::Timeline::new(None)),
    );
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    crate::register(&mut registry);
    let env = Vm::start(Options::new(image, os), registry).unwrap();
    session.attach(env.vm());
    Some(env)
}

#[test]
fn native_methods_fit_the_platform() {
    let Some(env) = runtime() else { return };
    let wrong: Vec<String> =
        Registry::check(&env).into_iter().filter(|line| line.contains("android")).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_service_can_be_made() {
    let Some(env) = runtime() else { return };
    let mut wrong = Vec::new();
    for name in crate::services::names() {
        match crate::services::find(&env, name) {
            Ok(service) if service.is_null() => wrong.push(format!("{name}: no such interface")),
            Ok(_) => {}
            Err(thrown) => wrong.push(format!("{name}: {}", env.describe(env.catch(thrown)))),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
