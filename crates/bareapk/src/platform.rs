//! Installed Android platforms. The files come from Google, and the user accepts Google's licence for them.

use std::path::PathBuf;

use bareapk_control::{Failure, FailureKind};
use bareapk_image::{Abi, Catalog, Error, Http, Info, License, Options, PackageFile, Progress};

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

fn failure(error: Error) -> Failure {
    let kind = match error {
        Error::Cancelled => FailureKind::Ended,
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

    /// Downloads a platform from Google (about 700 MB) and installs it (about 230 MB).
    ///
    /// `accept` gets Google's licence. It returns true when the user has read the text and agrees.
    pub fn install_platform(
        &self,
        api: u32,
        accept: &mut dyn FnMut(&License) -> bool,
        progress: Progress,
    ) -> Result<Platform> {
        let http = Http::new().map_err(failure)?;
        let catalog = Catalog::fetch(&http).map_err(failure)?;
        let package = catalog.find(&api.to_string(), Abi::Arm64V8a).ok_or_else(|| {
            Failure::new(FailureKind::NotFound, format!("Google has no package for API level {api}"))
        })?;
        if !accept(package.license()) {
            return Err(Failure::new(FailureKind::Ended, "the licence was not accepted"));
        }
        let folder = self.data_folder().join("downloads");
        let file = bareapk_image::download(&http, package, &package.license().accept(), &folder, progress)
            .map_err(failure)?;
        let platform = self.build(std::slice::from_ref(&file), progress)?;
        // The package has done its work. A file that stays costs only disk space.
        let _ = std::fs::remove_file(&file.path);
        let _ = std::fs::remove_dir(&folder);
        Ok(platform)
    }

    /// Installs a platform from package files that the user has.
    pub fn install_platform_from(&self, files: &[PathBuf], progress: Progress) -> Result<Platform> {
        let files: Vec<_> = files.iter().map(PackageFile::local).collect();
        self.build(&files, progress)
    }

    fn build(&self, files: &[PackageFile], progress: Progress) -> Result<Platform> {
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
