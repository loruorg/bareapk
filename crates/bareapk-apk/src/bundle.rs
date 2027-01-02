//! Apps in several parts: a base APK with split APKs, given as files or as one archive (`.apks`, `.xapk`, `.apkm`).

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;

use crate::manifest::attr;
use crate::res::xml::{Document, Event};
use crate::zip::Archive;
use crate::{Error, Result, native};

const WHAT: &str = "app archive";
const MANIFEST: &str = "AndroidManifest.xml";

/// One APK of an app.
#[derive(Clone, Debug)]
pub struct Part {
    pub archive: Archive,
    pub package: String,
    pub version_code: i32,
    /// `None` for the base APK.
    pub split: Option<String>,
    /// The feature that a configuration split belongs to. Empty for the base.
    pub config_for: Option<String>,
    pub min_sdk: i32,
    /// A build for its developer.
    pub debuggable: bool,
    /// Its name in the archive or on the disk.
    pub file: String,
    /// What the APK says about the others.
    splits: Splits,
}

#[derive(Clone, Debug, Default)]
struct Splits {
    /// A base APK that does not run alone.
    required: bool,
    /// Kinds of splits that must be there, such as `base__abi`.
    required_types: Vec<String>,
    /// The kinds that this APK is.
    types: Vec<String>,
}

/// A file that belongs on the shared storage of the device, such as an expansion file of a game.
#[derive(Clone, Debug)]
pub struct Extra {
    /// Below the shared storage, for example `Android/obb/com.example/main.1.com.example.obb`.
    pub path: String,
    pub data: Bytes,
}

#[derive(Clone, Debug, Default)]
pub struct Bundle {
    pub parts: Vec<Part>,
    pub extras: Vec<Extra>,
}

/// What a device needs from a bundle.
#[derive(Clone, Debug)]
pub struct Device<'a> {
    /// Processor types, best first.
    pub abis: &'a [&'a str],
    /// Dots per inch.
    pub density: u16,
    /// Languages such as `de`. Empty for all.
    pub languages: &'a [&'a str],
    pub sdk: i32,
}

/// What a configuration split is for, taken from its name.
#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    Abi(&'static str),
    Density(u16),
    Language(&'a str),
}

impl Part {
    fn new(archive: Archive, file: &str) -> Result<Self> {
        let manifest = archive.read_name(MANIFEST)?;
        let mut parser = Arc::new(Document::new(manifest)?).parse();
        let mut out = Self {
            archive,
            package: String::new(),
            version_code: 0,
            split: None,
            config_for: None,
            min_sdk: 1,
            debuggable: false,
            file: file.to_owned(),
            splits: Splits::default(),
        };
        loop {
            match parser.next_event()? {
                Event::StartTag => {}
                Event::EndDocument => break,
                _ => continue,
            }
            let number = |id| {
                let value = parser.find_attribute_id(id).and_then(|n| parser.attribute(n))?.value;
                value.is_int().then_some(value.data as i32)
            };
            match parser.name().as_deref() {
                Some("manifest") => {
                    let text =
                        |name| parser.find_attribute(None, name).and_then(|n| parser.attribute_text(n));
                    out.package = text("package").unwrap_or_default();
                    out.split = text("split").filter(|s| !s.is_empty());
                    out.config_for = text("configForSplit");
                    out.version_code = number(attr::VERSION_CODE).unwrap_or(0);
                    let list = |id| {
                        let text = parser.find_attribute_id(id).and_then(|n| parser.attribute_text(n));
                        let text = text.unwrap_or_default();
                        text.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()
                    };
                    let (types, required_types): (_, Vec<String>) =
                        (list(attr::SPLIT_TYPES), list(attr::REQUIRED_SPLIT_TYPES));
                    let required =
                        number(attr::IS_SPLIT_REQUIRED).unwrap_or(0) != 0 || !required_types.is_empty();
                    out.splits = Splits { required, required_types, types };
                }
                Some("uses-sdk") => out.min_sdk = number(attr::MIN_SDK_VERSION).unwrap_or(1),
                Some("application") => {
                    out.debuggable = number(attr::DEBUGGABLE).unwrap_or(0) != 0;
                    break;
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// The name that the APK has on a device.
    pub fn installed_name(&self) -> String {
        self.split.as_ref().map_or_else(|| "base.apk".to_owned(), |split| format!("split_{split}.apk"))
    }

    fn target(&self) -> Option<Target<'_>> {
        // `config.de` for the base and `feature.config.de` for a feature.
        let split = self.split.as_deref()?;
        let name =
            split.strip_prefix("config.").or_else(|| split.split_once(".config.").map(|(_, name)| name))?;
        Some(match name {
            "arm64_v8a" => Target::Abi("arm64-v8a"),
            "armeabi_v7a" => Target::Abi("armeabi-v7a"),
            "armeabi" => Target::Abi("armeabi"),
            "x86" => Target::Abi("x86"),
            "x86_64" => Target::Abi("x86_64"),
            "riscv64" => Target::Abi("riscv64"),
            "ldpi" => Target::Density(120),
            "mdpi" => Target::Density(160),
            "tvdpi" => Target::Density(213),
            "hdpi" => Target::Density(240),
            "xhdpi" => Target::Density(320),
            "xxhdpi" => Target::Density(480),
            "xxxhdpi" => Target::Density(640),
            language => Target::Language(language),
        })
    }

    /// The feature of a configuration split, or the split itself.
    fn feature(&self) -> &str {
        self.config_for.as_deref().unwrap_or_else(|| match self.target() {
            Some(_) => "",
            None => self.split.as_deref().unwrap_or_default(),
        })
    }
}

impl Bundle {
    /// Opens the files of an app. An archive with several APKs is one file.
    pub fn open(files: &[impl AsRef<Path>]) -> Result<Self> {
        let mut out = Self::default();
        for file in files {
            let name = file.as_ref().file_name().unwrap_or_default().to_string_lossy();
            out.add(Archive::open(file)?, &name)?;
        }
        out.check()
    }

    /// If a developer works on the app, so that its files can change at any time.
    pub fn is_debuggable(&self) -> bool {
        self.parts.iter().any(|part| part.debuggable)
    }

    /// The same for an archive in memory.
    pub fn from_archive(archive: Archive, name: &str) -> Result<Self> {
        let mut out = Self::default();
        out.add(archive, name)?;
        out.check()
    }

    fn add(&mut self, archive: Archive, name: &str) -> Result<()> {
        if archive.contains(MANIFEST) {
            self.parts.push(Part::new(archive, name)?);
            return Ok(());
        }
        let names: Vec<String> = archive.entries().map(|e| archive.name(&e).into_owned()).collect();
        let apks: Vec<&String> = names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".apk")).collect();
        if apks.is_empty() {
            return Err(Error::unsupported(WHAT, format!("{name} has neither {MANIFEST} nor APK files")));
        }
        // Standalone APKs are for platforms without splits, and would be a second base.
        let splits = apks.iter().any(|n| n.starts_with("splits/"));
        for file in apks.iter().filter(|n| !splits || n.starts_with("splits/")) {
            self.parts.push(Part::new(Archive::new(archive.read_name(file)?)?, file)?);
        }
        for path in names.iter().filter(|n| n.starts_with("Android/") && !n.ends_with('/')) {
            self.extras.push(Extra { path: path.clone(), data: archive.read_name(path)? });
        }
        Ok(())
    }

    fn check(self) -> Result<Self> {
        let base = self.parts.iter().find(|p| p.split.is_none());
        let base = base.ok_or_else(|| Error::malformed(WHAT, "there is no base APK, only splits"))?;
        for part in &self.parts {
            if part.package != base.package {
                let detail = format!("{} belongs to {}, not to {}", part.file, part.package, base.package);
                return Err(Error::malformed(WHAT, detail));
            }
        }
        if base.splits.required && !self.has_required() {
            return Err(Error::MissingSplit { package: base.package.clone() });
        }
        Ok(self)
    }

    /// If there are splits, and all kinds that any of the APKs asks for.
    fn has_required(&self) -> bool {
        let is_there = |kind| self.parts.iter().any(|p| p.splits.types.contains(kind));
        self.parts.iter().any(|p| p.split.is_some())
            && self.parts.iter().flat_map(|p| &p.splits.required_types).all(is_there)
    }

    /// The parts that a device installs, the base first. Features are always installed.
    pub fn choose(&self, device: &Device) -> Result<Vec<Part>> {
        // An archive can have several forms of a split. The newest that the device can run is the best.
        let mut fitting: Vec<&Part> = Vec::new();
        for part in self.parts.iter().filter(|p| p.min_sdk <= device.sdk) {
            match fitting.iter_mut().find(|p| p.split == part.split) {
                Some(other) if part.min_sdk > other.min_sdk => *other = part,
                Some(_) => {}
                None => fitting.push(part),
            }
        }
        if !fitting.iter().any(|p| p.split.is_none()) {
            let needed =
                self.parts.iter().filter(|p| p.split.is_none()).map(|p| p.min_sdk).min().unwrap_or(0);
            let detail = format!("the app needs API level {needed}, and the device has {}", device.sdk);
            return Err(Error::unsupported(WHAT, detail));
        }
        let abi_of = |part: &Part| match part.target() {
            Some(Target::Abi(abi)) => Some(abi),
            _ => None,
        };
        let offered: Vec<&str> = fitting.iter().filter_map(|p| abi_of(p)).collect();
        let abi = device.abis.iter().find(|abi| offered.contains(*abi)).copied();
        let base_has_code =
            || fitting.iter().any(|p| p.target().is_none() && !native::abis(&p.archive).is_empty());
        if abi.is_none() && !offered.is_empty() && !base_has_code() {
            let detail = format!("the app has code for {}, not for this device", offered.join(", "));
            return Err(Error::unsupported(WHAT, detail));
        }
        let mut out: Vec<Part> = Vec::new();
        for part in &fitting {
            let wanted = match part.target() {
                None => true,
                Some(Target::Abi(of)) => Some(of) == abi,
                Some(Target::Language(of)) => {
                    let same = |l: &&str| l.split(['-', '_']).next() == Some(of);
                    device.languages.is_empty() || device.languages.iter().any(same)
                }
                Some(Target::Density(of)) => {
                    let others = fitting.iter().filter(|p| p.feature() == part.feature());
                    let others = others.filter_map(|p| match p.target() {
                        Some(Target::Density(d)) => Some(d),
                        _ => None,
                    });
                    Some(of) == best_density(others, device.density)
                }
            };
            if wanted {
                out.push((*part).clone());
            }
        }
        out.sort_by_key(|p| p.split.is_some());
        Ok(out)
    }
}

/// The smallest density that is not below the wanted one, or the largest.
fn best_density(all: impl Iterator<Item = u16>, wanted: u16) -> Option<u16> {
    all.reduce(|a, b| {
        let (low, high) = (a.min(b), a.max(b));
        if low >= wanted { low } else { high }
    })
}

#[cfg(test)]
mod tests;
