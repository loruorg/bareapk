//! The platform folder of a session.

use std::path::{Path, PathBuf};

use bareapk_control::{Failure, FailureKind};
use serde::Deserialize;

/// Newest format of the folder that this code reads.
const FORMAT: u32 = 1;

#[derive(Deserialize)]
struct Info {
    version: u32,
    api: u32,
    #[serde(default)]
    release: String,
    abis: Vec<String>,
}

/// A library that apps name in `uses-library`.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Library {
    pub name: String,
    /// Guest path of its JAR.
    pub jar: String,
    /// DEX files in the image. Empty when the classes are always there.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

pub(crate) struct Image {
    folder: PathBuf,
    pub api: u32,
    pub release: String,
    /// Processor types that this host can run with the libraries of the folder, best first.
    pub abis: Vec<String>,
    pub libraries: Vec<Library>,
}

impl Image {
    pub fn open(folder: &Path) -> Result<Self, Failure> {
        let fail = |text: String| {
            let text = format!("the platform folder {} cannot be used: {text}", folder.display());
            Failure::new(FailureKind::InvalidRequest, text)
        };
        let read = |name: &str| std::fs::read(folder.join(name)).map_err(|e| fail(format!("{name}: {e}")));
        let info: Info =
            serde_json::from_slice(&read("image.json")?).map_err(|e| fail(format!("image.json: {e}")))?;
        if info.version > FORMAT {
            return Err(fail(format!("it has format {}, and this program reads {FORMAT}", info.version)));
        }
        let libraries = match folder.join("framework/libraries.json") {
            path if path.exists() => serde_json::from_slice(&read("framework/libraries.json")?)
                .map_err(|e| fail(format!("libraries.json: {e}")))?,
            _ => Vec::new(),
        };
        // The processor of the host comes first. The others are translated.
        let own = if cfg!(target_arch = "x86_64") { "x86_64" } else { "arm64-v8a" };
        let mut abis: Vec<String> = info.abis.into_iter().filter(|a| a == own || a == "arm64-v8a").collect();
        abis.sort_by_key(|a| a != own);
        Ok(Self { folder: folder.to_owned(), api: info.api, release: info.release, abis, libraries })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }
}
