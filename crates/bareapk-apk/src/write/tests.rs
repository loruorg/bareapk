use std::sync::Arc;

use super::*;
use crate::manifest::{Element, Manifest, attr};
use crate::res::{ApkAssets, AssetManager, Usage};
use crate::sign;
use crate::zip::Archive;

const LABEL: u32 = 0x7f01_0000;
const ICON: u32 = 0x7f02_0001;

fn apk() -> Vec<u8> {
    let main = Element::new("activity").with_text(attr::NAME, "name", ".Main").with_child(
        Element::new("intent-filter").with_child(Element::new("action").with_text(
            attr::NAME,
            "name",
            "android.intent.action.MAIN",
        )),
    );
    let application = Element::new("application")
        .with_resource(attr::LABEL, "label", LABEL, None)
        .with_resource(attr::ICON, "icon", ICON, None)
        .with_child(main);
    let manifest = Element::new("manifest")
        .with_plain("package", "com.example.b\u{fc}cher")
        .with_int(attr::VERSION_CODE, "versionCode", 7)
        .with_text(attr::VERSION_NAME, "versionName", "1.\u{1f600}")
        .with_child(application);
    let table = [
        Resource { kind: "string", name: "label", density: 0, content: Content::Text("Gr\u{fc}n") },
        Resource { kind: "mipmap", name: "other", density: 0, content: Content::Color(0xff00_ff00) },
        Resource { kind: "mipmap", name: "icon", density: 480, content: Content::Text("res/icon.png") },
    ];
    zip(&[
        ("AndroidManifest.xml", &xml(&manifest)),
        ("resources.arsc", &resources("com.example", &table)),
        ("res/icon.png", b"picture"),
    ])
}

fn open(apk: Vec<u8>) -> AssetManager {
    let apk = ApkAssets::from_archive(Archive::new(apk.into()).unwrap(), None, Usage::default()).unwrap();
    let mut assets = AssetManager::new();
    assets.set_apks(vec![Arc::new(apk)]);
    assets
}

#[test]
fn a_package_reads_as_it_was_written() {
    let mut assets = open(apk());
    let root = Element::read(&mut assets, 0).unwrap();
    assert_eq!(root.attributes.plain("package"), Some("com.example.b\u{fc}cher"));
    let application = root.child("application").unwrap();
    let (label, icon) = (application.attributes.get(attr::LABEL), application.attributes.get(attr::ICON));
    assert_eq!(label.and_then(|a| a.text.as_deref()), Some("Gr\u{fc}n"));
    assert_eq!(icon.map(|a| (a.resource, a.text.as_deref())), Some((ICON, Some("res/icon.png"))));
    assert_eq!(root.attributes.text(attr::VERSION_NAME).as_deref(), Some("1.\u{1f600}"));
    assert_eq!(root.attributes.int(attr::VERSION_CODE), Some(7));
}

#[test]
fn a_written_manifest_is_the_same_as_its_elements() {
    let root = Element::new("manifest").with_plain("package", "com.example").with_child(
        Element::new("application")
            .with_bool(attr::HAS_CODE, "hasCode", false)
            .with_child(Element::new("activity").with_text(attr::NAME, "name", "Main")),
    );
    let mut assets = open(zip(&[("AndroidManifest.xml", &xml(&root))]));
    let (direct, read) = (Manifest::from_element(&root).unwrap(), Manifest::read(&mut assets, 0).unwrap());
    assert_eq!(direct.activities[0].name, "com.example.Main");
    assert_eq!(read.activities[0].name, direct.activities[0].name);
    assert_eq!((read.application.has_code, direct.application.has_code), (false, false));
}

#[test]
fn files_begin_at_a_multiple_of_four() {
    let assets = open(apk());
    for name in ["AndroidManifest.xml", "resources.arsc", "res/icon.png"] {
        assert_eq!(assets.open_in(0, name).unwrap().mapped_at.unwrap() % 4, 0, "{name}");
    }
}

#[test]
fn the_signature_of_a_name_is_valid_and_its_own() {
    let signer = Signer::of("com.example");
    let signed = signer.sign(apk());
    let archive = Archive::new(signed.clone().into()).unwrap();
    assert_eq!(sign::verify(&archive, 34).unwrap(), signer.signature());
    assert_eq!(Signer::of("com.example").signature(), signer.signature());
    assert_ne!(Signer::of("com.example.other").signature(), signer.signature());
    assert!(open(signed.clone()).open_in(0, "res/icon.png").is_ok());
    // A change in the file is found.
    let mut changed = signed;
    let at = changed.windows(7).position(|bytes| bytes == b"picture").unwrap();
    changed[at] ^= 1;
    assert!(sign::verify(&Archive::new(changed.into()).unwrap(), 34).is_err());
}
