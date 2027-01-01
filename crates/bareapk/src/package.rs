use std::{path::Path, sync::Arc};

use bareapk_apk::{
    Bytes,
    bundle::{Bundle, Part},
    manifest::{Manifest, attr},
    res::{ApkAssets, AssetManager, Config, Usage},
    sign::{Signature, fingerprint, verify_all},
};
use bareapk_control::{Failure, FailureKind};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Serialize, Serializer};

use crate::{Result, drawable, picture};

/// The largest icon, in pixels on each side.
const LARGEST_ICON: u32 = 1024;
/// The Android version whose rules say which resources and which signature count.
const SDK: u16 = crate::platform::DEFAULT_API as u16;

/// What an APK file is, without starting it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct AppPackage {
    /// Name such as `org.example.notes`.
    pub package: String,
    /// Name for people, in English when the app has it.
    pub label: String,
    /// Version for people.
    pub version_name: String,
    /// Version for programs. It grows with each release.
    pub version_code: i64,
    /// Oldest API level that the app accepts.
    pub min_sdk: i32,
    /// API level that the app was made for.
    pub target_sdk: i32,
    /// Processors that its machine code is for. It is empty when the app has no machine code.
    pub abis: Vec<String>,
    /// Permissions that it asks for.
    pub permissions: Vec<String>,
    /// Activity that opens first.
    pub main_activity: Option<String>,
    /// Its icon as a PNG file, in Base64 in JSON. It is only there when [`inspect`](Self::inspect) was asked for it, and when
    /// the resources are enough to draw it. A running app draws each icon: [`App::icon`](crate::App::icon).
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "as_base64")]
    pub icon: Option<Vec<u8>>,
    /// The makers: the SHA-256 of each signing certificate, hexadecimal and in lower case. It is empty without a valid signature.
    ///
    /// A phone installs an update when it has the signers of the installed version, or when all of these are in its
    /// [`lineage`](Self::lineage).
    pub signers: Vec<String>,
    /// The certificates that the maker used before, oldest first. It is empty when the key never changed.
    pub lineage: Vec<String>,
    /// Why the signature is not valid.
    pub signature_error: Option<String>,
}

fn as_base64<S: Serializer>(icon: &Option<Vec<u8>>, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    icon.as_ref().map(|png| STANDARD.encode(png)).serialize(serializer)
}

/// Opens the files of an app.
fn open(files: &[impl AsRef<Path>]) -> Result<Bundle> {
    let name = files.first().map_or("no file".into(), |file| file.as_ref().display().to_string());
    let bundle = Bundle::open(files).map_err(|error| cannot_read(&name, &error))?;
    if base_of(&bundle).is_none() {
        return Err(Failure::new(FailureKind::InvalidRequest, format!("`{name}` has no base APK")));
    }
    Ok(bundle)
}

fn cannot_read(name: &str, error: &bareapk_apk::Error) -> Failure {
    Failure::new(FailureKind::InvalidRequest, format!("cannot read `{name}`: {error}"))
}

fn base_of(bundle: &Bundle) -> Option<&Part> {
    bundle.parts.iter().find(|part| part.split.is_none())
}

/// The name of the package. This costs a start less than [`AppPackage::read`].
pub(crate) fn name(files: &[impl AsRef<Path>]) -> Result<String> {
    Ok(base_of(&open(files)?).map(|base| base.package.clone()).unwrap_or_default())
}

fn read_manifest(base: &Part) -> Result<Manifest> {
    let failed = |error| cannot_read(&base.file, &error);
    let mut assets = AssetManager::new();
    assets.set_apks(vec![Arc::new(
        ApkAssets::from_archive(base.archive.clone(), None, Usage::default()).map_err(failed)?,
    )]);
    let mut config = Config::default();
    (config.sdk, config.density) = (SDK, 420);
    config.set_locale("en-US");
    assets.set_config(config);
    Manifest::read(&mut assets, 0).map_err(failed)
}

/// The manifest of an app, with the values of its resources.
pub(crate) fn manifest(files: &[impl AsRef<Path>]) -> Result<Manifest> {
    let bundle = open(files)?;
    base_of(&bundle).map_or_else(|| Err(no_base()), read_manifest)
}

fn no_base() -> Failure {
    Failure::new(FailureKind::InvalidRequest, "there is no base APK")
}

impl AppPackage {
    /// Reads an APK and its splits, or an archive with split APKs (`.apks`, `.xapk`, `.apkm`). It reads all bytes, because the
    /// signature is for all of them.
    pub fn read(files: &[impl AsRef<Path>]) -> Result<Self> {
        Self::inspect(files, None)
    }

    /// The same, with the icon in this size: its width and height in pixels, at most 1024.
    pub fn inspect(files: &[impl AsRef<Path>], icon_size: Option<u32>) -> Result<Self> {
        if icon_size.is_some_and(|size| !(1..=LARGEST_ICON).contains(&size)) {
            let text = format!("an icon has 1 to {LARGEST_ICON} pixels on each side");
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        let bundle = open(files)?;
        let base = base_of(&bundle).ok_or_else(no_base)?;
        let manifest = read_manifest(base)?;
        let mut abis: Vec<_> = bundle.parts.iter().flat_map(|part| abis(&part.archive)).collect();
        abis.sort_unstable();
        abis.dedup();
        let label = manifest.application.attributes.text(attr::LABEL).map(|label| label.to_string());
        let icon = manifest.application.attributes.resource(attr::ICON);
        let signature = verify(&bundle, base);
        let prints = |some: &mut dyn Iterator<Item = &Bytes>| some.map(|der| fingerprint(der)).collect();
        Ok(Self {
            signers: signature.as_ref().map_or(Vec::new(), |found| prints(&mut found.present())),
            lineage: signature.as_ref().map_or(Vec::new(), |found| prints(&mut found.older())),
            signature_error: signature.err().map(|error| error.to_string()),
            icon: icon_size.and_then(|size| draw_icon(&bundle, base, icon, size)),
            label: label.filter(|label| !label.is_empty()).unwrap_or_else(|| manifest.package.clone()),
            version_name: manifest.version_name.unwrap_or_default(),
            version_code: manifest.version_code,
            min_sdk: manifest.min_sdk,
            target_sdk: manifest.target_sdk,
            abis,
            permissions: manifest.permissions.into_iter().map(|permission| permission.name).collect(),
            main_activity: manifest
                .activities
                .iter()
                .find(|activity| activity.is_launcher())
                .map(|activity| activity.name.clone()),
            package: manifest.package,
        })
    }
}

/// All APKs, the base first.
fn in_order<'a>(bundle: &'a Bundle, base: &'a Part) -> impl Iterator<Item = &'a Part> {
    std::iter::once(base).chain(bundle.parts.iter().filter(|part| part.split.is_some()))
}

fn verify(bundle: &Bundle, base: &Part) -> bareapk_apk::Result<Signature> {
    verify_all(in_order(bundle, base).map(|part| &part.archive), SDK.into())
}

/// The icon from the resources of all APKs, because a split has the pictures for its density.
fn draw_icon(bundle: &Bundle, base: &Part, id: u32, size: u32) -> Option<Vec<u8>> {
    let apks = in_order(bundle, base);
    let read = |part: &Part| ApkAssets::from_archive(part.archive.clone(), None, Usage::default());
    let mut assets = AssetManager::new();
    assets.set_apks(apks.map(|part| read(part).map(Arc::new)).collect::<std::result::Result<_, _>>().ok()?);
    let mut config = Config::default();
    config.sdk = SDK;
    config.set_locale("en-US");
    assets.set_config(config);
    picture::png(size, size, &drawable::icon(&mut assets, id, size)?).ok()
}

/// Folders below `lib/`.
fn abis(archive: &bareapk_apk::zip::Archive) -> Vec<String> {
    let names = archive.entries().filter_map(|entry| {
        let name = archive.name(&entry);
        let (abi, library) = name.strip_prefix("lib/")?.split_once('/')?;
        library.ends_with(".so").then(|| abi.to_owned())
    });
    names.collect()
}
