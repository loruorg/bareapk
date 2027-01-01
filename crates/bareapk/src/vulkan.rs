//! The Vulkan of a Mac. macOS has none of its own, so a setup gets the official build of MoltenVK by Khronos, which draws with
//! Metal. It has the license Apache-2.0.
//!
//! Other systems get theirs with the driver of the graphics card.

use std::fs;
use std::path::PathBuf;

use bareapk_image::{Error, Http, Part, Progress};

use crate::Runtime;

const URL: &str = "https://github.com/KhronosGroup/MoltenVK/releases/download/v1.4.2/MoltenVK-macos.tar";
/// A new version has a new name, so the old file is never taken for it.
const NAME: &str = "libMoltenVK-1.4.2.dylib";
/// The name of one that the user has put there. It goes before that of a setup.
const OWN: &str = "libMoltenVK.dylib";

/// The archive has the library for both processor types without compression, one after the other. A setup reads only its own.
const PART: Part = if cfg!(target_arch = "x86_64") {
    Part {
        url: URL,
        from: 48_273_408,
        size: 5_596_976,
        sha256: "c36de464416650072a13deb06a4ced0d88e2ca9565f6d4562ffccf3128ce9ded",
    }
} else {
    Part {
        url: URL,
        from: 53_876_736,
        size: 5_305_840,
        sha256: "2d6104e391b035d3a512751d2e8e054f6d783ce68ddf6c53611907234ff05193",
    }
};

impl Runtime {
    fn vulkan_folder(&self) -> PathBuf {
        self.data_folder().join("vulkan")
    }

    /// The Vulkan that the user or a setup has put there for a Mac. The other systems have their own.
    pub(crate) fn vulkan(&self) -> Option<PathBuf> {
        let files = [OWN, NAME].map(|name| self.vulkan_folder().join(name));
        files.into_iter().find(|file| cfg!(target_os = "macos") && file.is_file())
    }

    /// Bytes that a [setup](Self::set_up) downloads for games with Vulkan. Only a Mac without it needs them.
    pub fn missing_vulkan(&self) -> u64 {
        if cfg!(target_os = "macos") && self.vulkan().is_none() { PART.size as u64 } else { 0 }
    }

    /// Gets the Vulkan of a Mac when it is not there.
    pub(crate) fn install_vulkan(&self, progress: Progress) -> Result<(), Error> {
        if self.missing_vulkan() == 0 {
            return Ok(());
        }
        let bytes = Http::new()?.part(&PART, progress)?;
        let file = self.vulkan_folder().join(NAME);
        let new = file.with_extension("new");
        let written = (|| {
            fs::create_dir_all(self.vulkan_folder())?;
            fs::write(&new, &bytes)?;
            fs::rename(&new, &file)
        })();
        written.map_err(|source| Error::Io { action: "write", path: file.display().to_string(), source })
    }
}

/// Why games with Vulkan do not run after a setup, for people.
pub(crate) fn warning(error: &Error) -> String {
    let why = match error {
        Error::Refused { url, status } => format!("the server answered {status} for {url}"),
        other => other.to_string(),
    };
    format!("Games that need Vulkan do not run: {why}. The next `bareapk setup` tries it again.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_gets_the_library_of_a_setup() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = Runtime::in_folder(folder.path()).unwrap();
        assert_eq!(runtime.vulkan(), None);
        assert_eq!(runtime.missing_vulkan() > 0, cfg!(target_os = "macos"));
        fs::create_dir(runtime.vulkan_folder()).unwrap();
        for name in [NAME, OWN] {
            let file = runtime.vulkan_folder().join(name);
            fs::write(&file, "code").unwrap();
            assert_eq!(runtime.vulkan(), cfg!(target_os = "macos").then_some(file));
            // It is there, so nothing is downloaded.
            assert_eq!(runtime.missing_vulkan(), 0);
            runtime.install_vulkan(&mut |_| panic!("a download")).unwrap();
        }
    }

    #[test]
    fn a_warning_says_what_does_not_run() {
        let text = warning(&Error::Refused { url: "https://a.example/b".into(), status: 404 });
        assert!(text.starts_with("Games that need Vulkan do not run: the server answered 404"), "{text}");
    }
}
