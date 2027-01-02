//! The start image: the platform's classes as a session has them after its first moments, made once for each platform and
//! version of the program.

#[cfg(all(feature = "jit", any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
mod code;
#[cfg(not(all(
    feature = "jit",
    any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")
)))]
#[path = "../without/ahead.rs"]
mod code;
mod natives;
#[cfg(all(test, target_os = "linux"))]
mod second;
mod steps;

use std::path::Path;

use bareapk_control::{Failure, FailureKind, SessionOptions};
use bareapk_os::{HostFolder, Mount, Os, OsConfig};
use bareapk_vm::image::app_make::{self, Made as MadeForApp};
use bareapk_vm::image::make::{self, Made, MakeCode};
use bareapk_vm::{Options, Registry, StartImages};

use crate::device::Device;
use crate::image::Image;
use crate::{launch, phone};

pub(crate) use steps::STEPS;

/// Sessions use a start image if there is one, and the program makes it. A system where that does not work gets a false here.
/// Tests ask for the image on every system.
pub const USES_START_IMAGE: bool = true;

/// The classes that apps need at their start, in the order in which they need them.
const CLASSES: &str = include_str!("classes.txt");

/// The size of the addresses in the machine code of an app. The platform keeps numbers that depend on it, so each has its own
/// images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addresses {
    Bits64,
    Bits32,
}

/// Where the start images of a platform folder are.
pub(crate) fn images(platform: &Path) -> StartImages {
    StartImages { folder: platform.join("start"), target: code::target() }
}

/// Marks the natives that may run while an image is made.
pub(crate) fn register(reg: &mut Registry) {
    natives::register(reg);
}

/// Makes the start image for this platform folder and this program. Sessions that start later use it.
///
/// The result is None when the image is there already, or when another process makes it now.
///
/// `classes` takes the place of the built-in list. [`Runtime::used_classes`](crate::Runtime::used_classes) gives such lists.
pub fn make_start_image(
    platform: &Path,
    classes: Option<&str>,
    addresses: Addresses,
) -> Result<Option<Made>, Failure> {
    let usual = SessionOptions::new(platform, "", "");
    make_in(&usual, addresses, classes.unwrap_or(CLASSES), images(platform), &code::make)
}

/// Makes the image of an app for its next sessions. `plan` and `to` are what
/// [`Runtime::plan_app_image`](crate::Runtime::plan_app_image) gave.
pub fn make_app_image(
    platform: &Path,
    plan: &str,
    to: &Path,
    addresses: Addresses,
) -> Result<MadeForApp, Failure> {
    let mut options = maker_options(&SessionOptions::new(platform, "", ""), addresses)?;
    options.start_images = Some(images(platform));
    app_make::make_app_image(&options, launch::registry(), plan, to, Some(&code::make_for_app))
        .map_err(|e| Failure::new(FailureKind::Internal, e.to_string()))
}

/// Lines about the natives without a mark that static initializers call, for whoever changes the lists of this module.
pub fn survey_start_image(platform: &Path, classes: Option<&str>) -> Result<Vec<String>, Failure> {
    let failed = |e: String| Failure::new(FailureKind::Internal, e);
    let options = maker_options(&SessionOptions::new(platform, "", ""), Addresses::Bits64)?;
    let survey = make::survey(&options, launch::registry(), classes.unwrap_or(CLASSES), STEPS);
    let (calls, refused) = survey.map_err(|e| failed(e.to_string()))?;
    let calls = calls.into_iter().map(|(native, classes)| {
        let classes: Vec<String> = classes.into_iter().collect();
        format!("{native} by {}", classes.join(", "))
    });
    Ok(calls.chain(refused.into_iter().map(|(class, why)| format!("{class}: {why}"))).collect())
}

/// The options say what the device is like while the image is made. Nothing of that may be in the image: what asks for it
/// waits for a session.
fn make_in(
    session: &SessionOptions,
    addresses: Addresses,
    classes: &str,
    images: StartImages,
    code: MakeCode<'_>,
) -> Result<Option<Made>, Failure> {
    let mut options = maker_options(session, addresses)?;
    options.start_images = Some(images);
    let failed = |e: make::MakeError| Failure::new(FailureKind::Internal, e.to_string());
    make::make(&options, launch::registry, classes, STEPS, Some(code)).map_err(failed)
}

/// A device without an app.
fn maker_options(session: &SessionOptions, addresses: Addresses) -> Result<Options, Failure> {
    let image = Image::open(&session.image)?;
    let device = Device::new(session, image.api);
    let mut config =
        OsConfig { properties: phone::properties(session, &image, &device, None), ..OsConfig::default() };
    config.environment.extend(Image::class_paths(&image.boot_jars()));
    // A class that starts aside can ask for them. It gets what a phone without a user has, not what this maker has.
    config.properties.retain(|(name, _)| !natives::OF_SESSION.contains(&name.as_str()));
    if addresses == Addresses::Bits32 {
        config.uname.machine = "armv8l".into();
    }
    for (at, from) in [
        ("/system/etc", "etc"),
        ("/system/fonts", "fonts"),
        ("/system/framework", "framework"),
        ("/system/usr/hyphen-data", "hyphen"),
        ("/apex/com.android.i18n/etc/icu", "icu"),
        ("/apex/com.android.tzdata/etc/tz", "tz/tz"),
        ("/apex/com.android.tzdata/etc/icu", "tz/icu"),
    ] {
        // A small image may lack a part, for example the hyphenation data.
        if image.path(from).exists() {
            config.mounts.push(Mount::host(at, HostFolder::read_only(image.path(from))));
        }
    }
    let failed = |text: String| Failure::new(FailureKind::Internal, text);
    let no_files = |e: bareapk_os::Errno| failed(format!("cannot prepare the files: {}", e.message()));
    let os = Os::new(config).map_err(no_files)?;
    os.use_null_streams().map_err(no_files)?;
    Ok(Options::new(&session.image, os))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bareapk_control::Theme;

    use super::*;

    /// Two makers with other settings, at another time, must write the same bytes. A difference is something that a static
    /// initializer took from its session, and that all sessions would then share.
    #[test]
    fn an_image_has_nothing_of_the_session_that_made_it() {
        let Some(platform) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return;
        };
        let base = std::env::temp_dir().join(format!("bareapk-two-images-{}", std::process::id()));
        let one = SessionOptions::new(&platform, "", "");
        let mut other = SessionOptions::new(&platform, "", "");
        other.locale = Some("ar-EG".into());
        other.time_zone = Some("Asia/Kathmandu".into());
        other.theme = Theme::Dark;
        other.display.density = 213;
        let make = |name: &str, session: &SessionOptions| {
            let images = StartImages { folder: base.join(name), target: code::target() };
            // The threads of the compiler take their methods in another order each time, so the code differs. The image must
            // not, and what the compiler looks up is in it.
            let made = make_in(session, Addresses::Bits64, CLASSES, images, &|env, path, key| {
                code::make(env, path, key).map(|_| None)
            });
            let made = made.unwrap().unwrap();
            assert!(made.started > 500, "{} classes started", made.started);
            std::fs::read(made.file).unwrap()
        };
        // At the same time, so that they do not get the same addresses one after the other.
        let [a, b] = &std::thread::scope(|s| {
            let first = s.spawn(|| make("one", &one));
            let second = make("other", &other);
            [first.join().unwrap(), second]
        });
        let differs = a.chunks(8).zip(b.chunks(8)).position(|(x, y)| x != y);
        assert_eq!(differs.map(|n| format!("{:#x}", n * 8)), None, "the first difference in the file");
        assert_eq!(a.len(), b.len());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
