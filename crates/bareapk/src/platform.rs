//! Installed Android platforms. The files come from Google, and the user accepts Google's license for them.

use std::path::PathBuf;

use bareapk_control::{Failure, FailureKind};
use bareapk_image::{Error, Info, Options, PackageFile, Progress};

use crate::{Result, Runtime};

/// The Android version that BareAPK is made for: Android 14.
pub const DEFAULT_API: u32 = 34;

/// An installed platform.
#[derive(Clone, Debug)]
pub struct Platform {
    /// Its folder.
    pub folder: PathBuf,
    /// Version, processors and sources.
    pub info: Info,
}

pub(crate) fn failure(error: Error) -> Failure {
    if matches!(error, Error::Cancelled) {
        return crate::setup::cancelled();
    }
    let kind = match error {
        Error::Refused { .. } => FailureKind::NotFound,
        _ => FailureKind::Internal,
    };
    let hint = if matches!(error, Error::Refused { .. }) {
        ". Google refuses some networks. Try another one, or download the package elsewhere and install it from the file."
    } else {
        ""
    };
    Failure::new(kind, format!("{error}{hint}"))
}

impl Runtime {
    /// The platform folder that somebody has chosen in place of an installed one. The inner `None` is for a folder that has no
    /// platform.
    #[allow(clippy::option_option)]
    pub(crate) fn given_platform(&self) -> Option<Option<Platform>> {
        let folder = self.given_image()?;
        Some(Info::read(folder).ok().map(|info| Platform { folder: folder.to_owned(), info }))
    }

    /// Installed platforms, the newest first.
    pub fn platforms(&self) -> Vec<Platform> {
        let folders = std::fs::read_dir(self.platforms_folder())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path());
        let mut platforms: Vec<_> =
            folders.filter_map(|folder| Some(Platform { info: Info::read(&folder).ok()?, folder })).collect();
        platforms.sort_by_key(|platform| std::cmp::Reverse(platform.info.api));
        platforms
    }

    /// Installs a platform from package files that the user has.
    pub(crate) fn install_platform_from(&self, files: &[PathBuf], progress: Progress) -> Result<Platform> {
        let files: Vec<_> = files.iter().map(PackageFile::local).collect();
        self.build(&files, progress)
    }

    pub(crate) fn build(&self, files: &[PackageFile], progress: Progress) -> Result<Platform> {
        let platforms = self.platforms_folder();
        let failed = |error: std::io::Error| {
            Failure::new(FailureKind::Internal, format!("cannot use `{}`: {error}", platforms.display()))
        };
        std::fs::create_dir_all(&platforms).map_err(failed)?;
        // The API level is known only after the build.
        let work = platforms.join(format!("new-{}", std::process::id()));
        let info =
            bareapk_image::build(files, &work, &Options { replace: true }, progress).map_err(failure)?;
        let folder = platforms.join(format!("android-{}", info.api));
        if folder.exists() {
            std::fs::remove_dir_all(&folder).map_err(failed)?;
        }
        std::fs::rename(&work, &folder).map_err(failed)?;
        Ok(Platform { folder, info })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_runtime_wants_what_the_setup_makes() {
        assert_eq!(bareapk_framework::IMAGE_RULES, bareapk_image::RULES);
        assert_eq!(bareapk_framework::IMAGE_FORMAT, bareapk_image::FORMAT);
    }
}
