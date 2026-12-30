use std::{path::Path, sync::Arc};

use bareapk_apk::{
    bundle::Bundle,
    manifest::{Manifest, attr},
    res::{ApkAssets, AssetManager, Config, Usage},
};
use bareapk_control::{Failure, FailureKind};
use serde::Serialize;

use crate::Result;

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
}

impl AppPackage {
    /// Reads an APK and its splits, or an archive with split APKs (`.apks`, `.xapk`, `.apkm`).
    pub fn read(files: &[impl AsRef<Path>]) -> Result<Self> {
        let name = files.first().map_or("no file".into(), |file| file.as_ref().display().to_string());
        let failed =
            |error| Failure::new(FailureKind::InvalidRequest, format!("cannot read `{name}`: {error}"));
        let bundle = Bundle::open(files).map_err(failed)?;
        let base = bundle.parts.iter().find(|part| part.split.is_none());
        let base = base
            .ok_or_else(|| Failure::new(FailureKind::InvalidRequest, format!("`{name}` has no base APK")))?;
        let mut assets = AssetManager::new();
        assets.set_apks(vec![Arc::new(
            ApkAssets::from_archive(base.archive.clone(), None, Usage::default()).map_err(failed)?,
        )]);
        let mut config = Config::default();
        (config.sdk, config.density) = (34, 420);
        config.set_locale("en-US");
        assets.set_config(config);
        let manifest = Manifest::read(&mut assets, 0).map_err(failed)?;
        let mut abis: Vec<_> = bundle.parts.iter().flat_map(|part| abis(&part.archive)).collect();
        abis.sort_unstable();
        abis.dedup();
        let label = manifest.application.attributes.text(attr::LABEL).map(|label| label.to_string());
        Ok(Self {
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

/// Folders below `lib/`.
fn abis(archive: &bareapk_apk::zip::Archive) -> Vec<String> {
    let names = archive.entries().iter().filter_map(|entry| {
        let name = archive.name(entry);
        let (abi, library) = name.strip_prefix("lib/")?.split_once('/')?;
        library.ends_with(".so").then(|| abi.to_owned())
    });
    names.collect()
}
