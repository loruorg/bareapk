use super::*;
use crate::manifest::Element;
use crate::write::{xml, zip};

fn apk(split: Option<&str>, config_for: Option<&str>, min_sdk: i32, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut manifest = Element::new("manifest").with_plain("package", "com.example").with_int(
        attr::VERSION_CODE,
        "versionCode",
        3,
    );
    if let Some(split) = split {
        manifest = manifest.with_plain("split", split);
    }
    if let Some(of) = config_for {
        manifest = manifest.with_plain("configForSplit", of);
    }
    let manifest = manifest.with_child(Element::new("uses-sdk").with_int(
        attr::MIN_SDK_VERSION,
        "minSdkVersion",
        min_sdk,
    ));
    let manifest = xml(&manifest.with_child(Element::new("application")));
    zip(&[&[(MANIFEST, &manifest[..])], files].concat())
}

fn bundle(files: &[(&str, Vec<u8>)]) -> Result<Bundle> {
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, &d[..])).collect();
    Bundle::from_archive(Archive::new(zip(&files).into())?, "test.apks")
}

fn sample() -> Bundle {
    bundle(&[
        ("toc.pb", vec![1, 2, 3]),
        ("splits/base-de.apk", apk(Some("config.de"), Some(""), 21, &[])),
        ("splits/base-en.apk", apk(Some("config.en"), Some(""), 21, &[])),
        ("splits/base-master.apk", apk(None, None, 21, &[])),
        ("splits/base-master_2.apk", apk(None, None, 30, &[])),
        ("splits/base-arm64_v8a.apk", apk(Some("config.arm64_v8a"), Some(""), 21, &[])),
        ("splits/base-x86_64.apk", apk(Some("config.x86_64"), Some(""), 21, &[])),
        ("splits/base-hdpi.apk", apk(Some("config.hdpi"), Some(""), 21, &[])),
        ("splits/base-xxhdpi.apk", apk(Some("config.xxhdpi"), Some(""), 21, &[])),
        ("splits/base-xxxhdpi.apk", apk(Some("config.xxxhdpi"), Some(""), 21, &[])),
        ("splits/map-master.apk", apk(Some("map"), None, 21, &[])),
        ("splits/map-hdpi.apk", apk(Some("map.config.hdpi"), Some("map"), 21, &[])),
        ("standalones/standalone-hdpi.apk", apk(None, None, 19, &[])),
        ("Android/obb/com.example/main.3.com.example.obb", b"data".to_vec()),
    ])
    .unwrap()
}

fn names(device: &Device) -> Vec<String> {
    sample()
        .choose(device)
        .unwrap()
        .iter()
        .map(|p| p.file.replace("splits/", "").replace(".apk", ""))
        .collect()
}

#[test]
fn takes_what_a_device_needs() {
    let mut device =
        Device { abis: &["arm64-v8a", "armeabi-v7a"], density: 420, languages: &["de-AT"], sdk: 34 };
    assert_eq!(
        names(&device),
        ["base-master_2", "base-de", "base-arm64_v8a", "base-xxhdpi", "map-master", "map-hdpi"]
    );
    (device.sdk, device.languages, device.density) = (28, &[], 160);
    assert_eq!(
        names(&device),
        ["base-master", "base-de", "base-en", "base-arm64_v8a", "base-hdpi", "map-master", "map-hdpi"]
    );
    device.density = 640;
    assert!(names(&device).contains(&"base-xxxhdpi".to_owned()));
    device.abis = &["armeabi-v7a"];
    let error = sample().choose(&device).unwrap_err().to_string();
    assert!(error.contains("arm64-v8a, x86_64"), "{error}");
    device.sdk = 19;
    assert!(sample().choose(&device).unwrap_err().to_string().contains("API level 21"));
}

#[test]
fn other_files_and_names() {
    let sample = sample();
    assert_eq!(sample.extras.len(), 1);
    assert_eq!(sample.extras[0].data, &b"data"[..]);
    let split = sample.parts.iter().find(|p| p.split.as_deref() == Some("config.de")).unwrap();
    assert_eq!(split.installed_name(), "split_config.de.apk");
    assert_eq!((split.package.as_str(), split.version_code), ("com.example", 3));
}

#[test]
fn wrong_archives() {
    assert!(bundle(&[("a.txt", vec![])]).unwrap_err().to_string().contains("neither"));
    let only_split = bundle(&[("a.apk", apk(Some("config.de"), None, 21, &[]))]);
    assert!(only_split.unwrap_err().to_string().contains("no base APK"));
}

#[test]
fn refuses_an_app_without_its_splits() {
    let part = |split: Option<&str>, required: bool, required_types: &str, types: &str| {
        let mut manifest = Element::new("manifest").with_plain("package", "com.example");
        if let Some(split) = split {
            manifest = manifest.with_plain("split", split);
        }
        if required {
            manifest = manifest.with_bool(attr::IS_SPLIT_REQUIRED, "isSplitRequired", true);
        }
        for (id, name, types) in [
            (attr::REQUIRED_SPLIT_TYPES, "requiredSplitTypes", required_types),
            (attr::SPLIT_TYPES, "splitTypes", types),
        ] {
            manifest = manifest.with_text(id, name, types);
        }
        zip(&[(MANIFEST, &xml(&manifest.with_child(Element::new("application")))[..])])
    };
    let open = |parts: &[&Vec<u8>]| {
        let names = ["a.apk", "b.apk", "c.apk"];
        bundle(&names.into_iter().zip(parts.iter().map(|part| part.to_vec())).collect::<Vec<_>>())
    };
    let is_missing = |parts: &[&Vec<u8>]| match open(parts) {
        Err(Error::MissingSplit { package }) => package == "com.example",
        other => panic!("{other:?}"),
    };
    let code = part(Some("config.x86_64"), false, "", "base__abi");
    let screen = part(Some("config.hdpi"), false, "", "base__density");
    let old = part(None, true, "", "");
    assert!(is_missing(&[&old]));
    assert_eq!(open(&[&old, &code]).unwrap().parts.len(), 2);
    let new = part(None, false, "base__abi, base__density", "");
    assert!(is_missing(&[&new]));
    assert!(is_missing(&[&new, &code]));
    assert_eq!(open(&[&new, &code, &screen]).unwrap().parts.len(), 3);
}

#[test]
fn native_libraries() {
    let files: &[(&str, &[u8])] = &[
        ("lib/x86_64/liba.so", b"a"),
        ("lib/arm64-v8a/liba.so", b"a"),
        ("lib/arm64-v8a/sub/libb.so", b"b"),
        ("lib/arm64-v8a/data.txt", b"b"),
        ("lib/arm64-v8a/libc.so", b"c"),
    ];
    let archive = Archive::new(apk(None, None, 21, files).into()).unwrap();
    assert_eq!(native::abis(&archive), ["x86_64", "arm64-v8a"]);
    let found: Vec<_> = native::libraries(&archive, "arm64-v8a").iter().map(|l| l.name).collect();
    assert_eq!(found, ["liba.so", "libc.so"]);
    let choose = |device: &[&str]| native::choose_abi([&archive], device);
    assert_eq!(choose(&["arm64-v8a", "x86_64"]), native::AbiChoice::Use("arm64-v8a".into()));
    assert_eq!(choose(&["x86"]), native::AbiChoice::Nothing(vec!["x86_64".into(), "arm64-v8a".into()]));
    let plain = Archive::new(apk(None, None, 21, &[]).into()).unwrap();
    assert_eq!(native::choose_abi([&plain], &["x86"]), native::AbiChoice::Any);
}
