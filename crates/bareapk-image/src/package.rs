//! The package file: Google's ZIP with a disk image in it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bareapk_apk::zip::{Archive, Method};

use crate::disk::{self, Disk, inflate::Inflate};
use crate::fs;
use crate::tree::Tree;
use crate::{Error, Result};

/// Processor types of packages that BareAPK can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Abi {
    #[serde(rename = "arm64-v8a")]
    Arm64V8a,
    #[serde(rename = "x86_64")]
    X86_64,
    /// 32-bit Arm. Packages with it end at Android 7, so it only adds libraries to a folder of a newer platform.
    #[serde(rename = "armeabi-v7a")]
    ArmeabiV7a,
}

impl Abi {
    pub const ALL: [Self; 3] = [Self::Arm64V8a, Self::X86_64, Self::ArmeabiV7a];

    pub fn name(self) -> &'static str {
        match self {
            Self::Arm64V8a => "arm64-v8a",
            Self::X86_64 => "x86_64",
            Self::ArmeabiV7a => "armeabi-v7a",
        }
    }

    /// The platform of the package that has the libraries for a folder of `platform`, for [`Catalog::find`](crate::Catalog::find).
    pub fn package_platform(self, platform: &str) -> &str {
        if self == Self::ArmeabiV7a { "24" } else { platform }
    }

    /// Names of the folder with libraries and of the dynamic linker on a device.
    pub(crate) fn places(self) -> (&'static str, &'static str) {
        if self == Self::ArmeabiV7a { ("lib", "linker") } else { ("lib64", "linker64") }
    }
}

impl fmt::Display for Abi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for Abi {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|abi| abi.name() == text)
            .ok_or_else(|| Error::unsupported("processor type", format!("{text}; use arm64-v8a, x86_64 or armeabi-v7a")))
    }
}

/// A package on the local disk.
#[derive(Clone, Debug)]
pub struct PackageFile {
    pub path: PathBuf,
    /// Checksum that was compared after the download. Goes into the folder's description.
    pub sha1: Option<String>,
}

impl PackageFile {
    /// Uses a file that the user has, for example from another network.
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), sha1: None }
    }

    pub(crate) fn open(&self) -> Result<OpenPackage> {
        OpenPackage::new(&self.path)
    }
}

pub(crate) struct OpenPackage {
    zip: Archive,
    /// Folder in the ZIP that has everything, for example `arm64-v8a/`.
    prefix: String,
    pub abi: Abi,
    pub revision: String,
    /// The number in the name of the package, for example `34` or `37.2`.
    pub platform: String,
    pub tag: String,
}

impl OpenPackage {
    fn new(path: &Path) -> Result<Self> {
        let zip = Archive::open(path)?;
        let prefix = zip
            .entries()
            .iter()
            .find_map(|e| zip.name(e).strip_suffix("source.properties").map(str::to_owned))
            .ok_or_else(|| {
                Error::unsupported("package", format!("{} has no source.properties", path.display()))
            })?;
        let text = zip.read_name(&format!("{prefix}source.properties"))?;
        let text = String::from_utf8_lossy(&text);
        let property = |name: &str| {
            text.lines()
                .filter_map(|line| line.split_once('='))
                .find(|(key, _)| key.trim() == name)
                .map(|(_, value)| value.trim().to_owned())
        };
        let need = |name: &str| {
            property(name)
                .ok_or_else(|| Error::malformed("package", format!("source.properties has no {name}")))
        };
        Ok(Self {
            abi: need("SystemImage.Abi")?.parse()?,
            revision: need("Pkg.Revision")?,
            platform: need("AndroidVersion.ApiLevel")?,
            tag: property("SystemImage.TagId").unwrap_or_else(|| "default".into()),
            prefix,
            zip,
        })
    }

    pub fn id(&self) -> String {
        format!("system-images;android-{};{};{}", self.platform, self.tag, self.abi)
    }

    /// The licences of the software in the package.
    pub fn notice(&self) -> Result<Option<bytes::Bytes>> {
        let entry = self.zip.find(&format!("{}NOTICE.txt", self.prefix));
        Ok(entry.map(|e| self.zip.read_checked(e)).transpose()?)
    }

    fn disk(&self, name: &str) -> Result<Option<Disk>> {
        let Some(entry) = self.zip.find(&format!("{}{name}", self.prefix)) else { return Ok(None) };
        let raw = self.zip.raw(entry)?;
        let disk: Disk = match entry.method {
            Method::Stored => Arc::new(raw),
            Method::Deflated => Arc::new(Inflate::new(raw, entry.len)),
        };
        disk::open(disk).map(Some)
    }

    /// The partitions with the platform, mounted as on a device. Modules are not mounted yet.
    pub fn tree(&self) -> Result<Tree> {
        let mut tree = Tree::default();
        let system = self.disk("system.img")?.ok_or_else(|| Error::missing("system.img"))?;
        let mut parts = disk::partitions(system)?;
        for name in ["product", "system_ext"] {
            if !parts.iter().any(|(n, _)| n == name)
                && let Some(disk) = self.disk(&format!("{name}.img"))?
            {
                parts.push((name.to_owned(), disk));
            }
        }
        if let [(name, _)] = &mut parts[..] {
            "system".clone_into(name);
        }
        for (name, disk) in parts {
            match name.as_str() {
                "system" => {
                    let files = fs::mount(disk)?;
                    // Until Android 9 the partition is the folder itself.
                    let names = files.list(&files.root()?)?;
                    let old = names.iter().any(|(n, _)| n == "build.prop");
                    tree.mount(if old { "/system" } else { "/" }, files);
                }
                "system_ext" | "product" => tree.mount(&format!("/{name}"), fs::mount(disk)?),
                _ => {}
            }
        }
        tree.find("/system/build.prop")?;
        Ok(tree)
    }
}
