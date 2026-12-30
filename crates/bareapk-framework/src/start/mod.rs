//! The start image: the platform's classes as a session has them after its first moments, made once for each platform and
//! version of the program.

mod natives;

use std::path::{Path, PathBuf};

use bareapk_control::{Failure, FailureKind, SessionOptions};
use bareapk_os::{HostFolder, Mount, Os, OsConfig};
use bareapk_vm::image::make::{self, Made};
use bareapk_vm::{Options, Registry};

use crate::device::Device;
use crate::image::Image;
use crate::launch;

/// The classes that apps need at their start, in the order in which they need them.
const CLASSES: &str = include_str!("classes.txt");

/// Where the start images of a platform folder are.
pub(crate) fn folder(image: &Path) -> PathBuf {
    image.join("start")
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
pub fn make_start_image(platform: &Path, classes: Option<&str>) -> Result<Option<Made>, Failure> {
    let failed = |e: String| Failure::new(FailureKind::Internal, e);
    let image = Image::open(platform)?;
    // Whatever these options say is not in the image: what asks for it waits for a session.
    let session = SessionOptions::new(platform, "", "");
    let device = Device::new(&session, image.api);
    let mut config =
        OsConfig { properties: launch::properties(&session, &image, &device), ..OsConfig::default() };
    for (at, from) in [
        ("/system/etc", "etc"),
        ("/system/fonts", "fonts"),
        ("/system/framework", "framework"),
        ("/system/usr/hyphen-data", "hyphen"),
        ("/apex/com.android.i18n/etc/icu", "icu"),
        ("/apex/com.android.tzdata/etc/tz", "tz/tz"),
        ("/apex/com.android.tzdata/etc/icu", "tz/icu"),
    ] {
        config.mounts.push(Mount::host(at, HostFolder::read_only(image.path(from))));
    }
    let os = Os::new(config).map_err(|e| failed(format!("cannot prepare the files: {}", e.message())))?;
    let list = classes.unwrap_or(CLASSES);
    make::make(&Options::new(platform, os), launch::registry, list, &folder(platform))
        .map_err(|e| failed(e.to_string()))
}
