//! The platform folder of a session.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use bareapk_control::{Failure, FailureKind, Phone};
use serde::Deserialize;

use crate::phone::features::{self, Features};

/// Newest format of the folder that this code reads.
pub const FORMAT: u32 = 1;
/// Number of the file rules that this code needs. A folder with a smaller one has not all files.
pub const RULES: u32 = 1;

#[derive(Deserialize)]
struct Info {
    version: u32,
    #[serde(default)]
    rules: u32,
    api: u32,
    #[serde(default)]
    abis: Vec<String>,
    /// The files and folders beside `image.json`.
    #[serde(default)]
    parts: Vec<String>,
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
    /// Processor types that this host can run with the libraries of the folder, best first.
    pub abis: Vec<String>,
    /// The types of the phone, also those without libraries in the folder. None for the phone of BareAPK, which has `abis`.
    pub of_phone: Option<Vec<String>>,
    /// What the phone can do. A manifest can ask for a permission only on a phone that can do something.
    pub features: Features,
    pub libraries: Vec<Library>,
}

/// An entry of `framework/boot.json`.
#[derive(Deserialize)]
struct Boot {
    /// The path on a phone.
    jar: String,
    file: String,
}

/// A JAR of the boot class path.
pub(crate) struct BootJar {
    /// The path on a phone.
    pub at: String,
    /// Its DEX files in the image, in order.
    pub files: Vec<String>,
}

/// The name and the value of a variable.
type Variable = (String, String);

impl Image {
    /// The JARs with the classes that a phone starts with. An image without the list has none.
    pub fn boot_jars(&self) -> Vec<BootJar> {
        let list = std::fs::read(self.path("framework/boot.json")).unwrap_or_default();
        let mut jars: Vec<BootJar> = Vec::new();
        for Boot { jar, file } in serde_json::from_slice::<Vec<Boot>>(&list).unwrap_or_default() {
            match jars.last_mut() {
                Some(last) if last.at == jar => last.files.push(file),
                _ => jars.push(BootJar { at: jar, files: vec![file] }),
            }
        }
        jars
    }

    /// The variables with their paths.
    pub fn class_paths(jars: &[BootJar]) -> Vec<Variable> {
        /// The parts of the system that are compiled together. The others are modules that change alone.
        const FIXED: [&str; 3] = ["/apex/com.android.art/", "/apex/com.android.i18n/", "/system/framework/"];
        const OF_SERVER: &str =
            "/system/framework/com.android.location.provider.jar:/system/framework/services.jar";
        if jars.is_empty() {
            return Vec::new();
        }
        let all: Vec<&str> = jars.iter().map(|jar| jar.at.as_str()).collect();
        let fixed: Vec<&str> =
            all.iter().copied().filter(|jar| FIXED.iter().any(|part| jar.starts_with(part))).collect();
        let variable = |name: &str, value: String| (name.to_owned(), value);
        vec![
            variable("DEX2OATBOOTCLASSPATH", fixed.join(":")),
            variable("BOOTCLASSPATH", all.join(":")),
            variable("SYSTEMSERVERCLASSPATH", OF_SERVER.to_owned()),
        ]
    }

    pub fn open(folder: &Path) -> Result<Self, Failure> {
        let fail = |text: String| {
            let text = format!("the platform folder {} cannot be used: {text}", folder.display());
            Failure::new(FailureKind::SetupNeeded, text)
        };
        let damaged = |name: &str, error: String| {
            fail(format!("{name}: {error}. Run `bareapk setup` to make the platform files"))
        };
        let read = |name: &str| std::fs::read(folder.join(name));
        let info = read("image.json").map_err(|e| damaged("image.json", e.to_string()))?;
        let info: Info = serde_json::from_slice(&info).map_err(|e| damaged("image.json", e.to_string()))?;
        if info.version > FORMAT {
            let version = info.version;
            return Err(fail(format!(
                "it has format {version}, and this program reads {FORMAT}. Install a newer BareAPK"
            )));
        }
        let again = format!("Run `bareapk setup --api {}` to make it again", info.api);
        if info.rules < RULES {
            return Err(fail(format!("it is from an older BareAPK and has not all files. {again}")));
        }
        // One listing costs less than a look at each part.
        let there = std::fs::read_dir(folder).map_err(|e| fail(e.to_string()))?;
        let there: Vec<OsString> = there.filter_map(|entry| Some(entry.ok()?.file_name())).collect();
        let is_gone = |part: &&String| !there.iter().any(|name| name == part.as_str());
        let gone: Vec<&str> = info.parts.iter().filter(is_gone).map(String::as_str).collect();
        if !gone.is_empty() {
            return Err(fail(format!("it is incomplete, without {}. {again}", gone.join(", "))));
        }
        let libraries = match read("framework/libraries.json") {
            Ok(list) => {
                serde_json::from_slice(&list).map_err(|e| damaged("libraries.json", e.to_string()))?
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(damaged("libraries.json", error.to_string())),
        };
        let abis = crate::code::offered().into_iter().filter(|name| info.abis.contains(name)).collect();
        Ok(Self {
            folder: folder.to_owned(),
            api: info.api,
            abis,
            of_phone: None,
            features: features::plain(&Phone::default()),
            libraries,
        })
    }

    /// The same for a phone that names its processor types. They count in its order.
    pub fn for_phone(mut self, phone: &Phone) -> Self {
        if let Some(types) = &phone.processor.abis {
            let names: Vec<String> = types.iter().map(|abi| abi.name().to_owned()).collect();
            self.abis = names.iter().filter(|name| self.abis.contains(name)).cloned().collect();
            self.of_phone = Some(names);
        }
        self.features = features::plain(phone);
        self
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_is_not_complete_names_the_fix() {
        let folder = std::env::temp_dir().join(format!("bareapk-image-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("etc")).unwrap();
        let open = |json: &str| {
            std::fs::write(folder.join("image.json"), json).unwrap();
            let failure = Image::open(&folder).err();
            failure.map(|f| (f.kind, f.message.rsplit_once("used: ").unwrap_or_default().1.to_owned()))
        };
        let setup = |text: &str| Some((FailureKind::SetupNeeded, text.to_owned()));
        let old = "it is from an older BareAPK and has not all files. Run `bareapk setup --api 34` to make it again";
        assert_eq!(open(r#"{"version":1,"api":34}"#), setup(old));
        let part = "it is incomplete, without fonts. Run `bareapk setup --api 30` to make it again";
        assert_eq!(open(r#"{"version":1,"rules":1,"api":30,"parts":["etc","fonts"]}"#), setup(part));
        let new = "it has format 9, and this program reads 1. Install a newer BareAPK";
        assert_eq!(open(r#"{"version":9,"api":34}"#), setup(new));
        assert_eq!(open(r#"{"version":1,"rules":1,"api":34,"parts":["etc"]}"#), None);
        std::fs::remove_dir_all(&folder).unwrap();
        let none = Image::open(&folder).err().unwrap();
        assert!(
            none.kind == FailureKind::SetupNeeded && none.message.contains("Run `bareapk setup`"),
            "{none}"
        );
    }
}
