//! Compares the Rust side with the classes of the platform in `BAREAPK_IMAGE`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use bareapk_control::{EngineHost, Event, FrameView, SessionOptions};
use bareapk_vm::{Attached, Env, Options, Ref, Registry, Thrown, Vm};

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
pub(crate) fn runtime() -> Option<Attached> {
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
        Vec::new(),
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

/// What the platform says about a typeface.
#[derive(Debug, PartialEq)]
struct Face {
    style: i32,
    weight: i32,
    axes: Vec<i32>,
}

/// The typefaces in a map by name.
fn faces(env: &Env, map: Ref) -> Result<BTreeMap<String, Face>, Thrown> {
    let mut out = BTreeMap::new();
    let entries: Ref = env.call(map, "entrySet", "()Ljava/util/Set;", ())?;
    let entries: Ref = env.call(entries, "toArray", "()[Ljava/lang/Object;", ())?;
    for entry in env.elements::<Ref>(entries)?.iter() {
        let name: Ref = env.call(entry, "getKey", "()Ljava/lang/Object;", ())?;
        let face: Ref = env.call(entry, "getValue", "()Ljava/lang/Object;", ())?;
        let axes: Ref = env.call_static(
            "android/graphics/Typeface",
            "nativeGetSupportedAxes",
            "(J)[I",
            (env.field::<i64>(face, "native_instance")?,),
        )?;
        let axes = if axes.is_null() { Vec::new() } else { env.read_array::<i32>(axes)?.to_vec() };
        let number = |name: &str| env.call::<i32>(face, name, "()I", ());
        out.insert(
            env.string(name)?,
            Face { style: number("getStyle")?, weight: number("getWeight")?, axes },
        );
    }
    Ok(out)
}

/// The list of typefaces that this crate gives to each app is the one that the platform's own code makes.
#[test]
fn typefaces_are_those_of_the_platform() {
    let Some(env) = runtime() else { return };
    let compare = || -> Result<_, Thrown> {
        const FONTS: &str = "android/graphics/fonts/SystemFonts";
        let types = "()Landroid/text/FontConfig;";
        let config: Ref = env.call_static(FONTS, "getSystemPreinstalledFontConfig", types, ())?;
        let types = "(Landroid/text/FontConfig;)Ljava/util/Map;";
        let families: Ref = env.call_static(FONTS, "buildSystemFallback", types, (config,))?;
        let types = "(Landroid/text/FontConfig;Ljava/util/Map;)Ljava/util/Map;";
        let expected: Ref = env.call_static(FONTS, "buildSystemTypefaces", types, (config, families))?;

        let memory = crate::natives::text::system_map(&env)?;
        let buffer: Ref = env.call(memory, "mapReadOnly", "()Ljava/nio/ByteBuffer;", ())?;
        let map = env.new_object("android/util/ArrayMap", "()V", ())?;
        let types = "(Ljava/nio/ByteBuffer;Ljava/util/Map;)[J";
        env.call_static::<Ref>("android/graphics/Typeface", "deserializeFontMap", types, (buffer, map))?;
        Ok((faces(&env, expected)?, faces(&env, map)?))
    };
    let (expected, found) = compare().unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
    assert!(expected.len() > 20, "{expected:?}");
    assert_eq!(expected, found);
}
