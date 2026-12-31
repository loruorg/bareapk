//! `fixtures` has a small app in three encodings of its table, and a shared library, made with `aapt2`.

use std::sync::Arc;

use super::xml::{Document, Event};
use super::*;

const LABEL: u32 = 0x7f02_0001;
const MODE: u32 = 0x7f02_0002;
const OTHER: u32 = 0x7f02_0003;
const SIZE: u32 = 0x7f02_0004;
const TINT: u32 = 0x7f02_0005;

fn apk(name: &str) -> Arc<ApkAssets> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/res/fixtures/{name}.zip"));
    Arc::new(ApkAssets::open(path, Some(format!("/data/{name}.apk")), Usage::default()).unwrap())
}

fn device(locale: &str, width: u16) -> Config {
    let mut config = Config { smallest_width_dp: width, density: 420, sdk: 34, ..Config::default() };
    config.set_locale(locale);
    config
}

/// The app and its library. The library has number 2.
fn assets(encoding: &str) -> AssetManager {
    let mut assets = AssetManager::new();
    assets.set_apks(vec![apk(&format!("app-{encoding}")), apk("lib")]);
    assets.set_config(device("en-US", 411));
    assets
}

fn id(assets: &AssetManager, name: &str) -> u32 {
    assets.find(name, "", "com.example.app").unwrap_or_else(|| panic!("no {name}"))
}

fn text(assets: &mut AssetManager, name: &str) -> String {
    let mut value = assets.value(id(assets, name), false, 0).unwrap();
    assets.resolve(&mut value).unwrap();
    assets.text(&value).unwrap_or_else(|| value.value.to_text().unwrap())
}

#[test]
fn every_encoding_gives_the_same_values() {
    for encoding in ["plain", "sparse", "compact"] {
        let assets = &mut assets(encoding);
        assert_eq!(text(assets, "string/plain"), "plain \u{20ac} \u{1f600}", "{encoding}");
        assert_eq!(text(assets, "string/alias"), "plain \u{20ac} \u{1f600}");
        assert_eq!(text(assets, "string/hello"), "Hello big world");
        assert_eq!(text(assets, "dimen/space"), "8.0dip");
        assert_eq!(text(assets, "integer/count"), "42");
        assert_eq!(text(assets, "bool/yes"), "true");
        assert_eq!(text(assets, "fraction/half"), "50.0%p");
        assert_eq!(text(assets, "color/blue"), "#ff0000ff");
        assets.set_config(device("de-AT", 800));
        assert_eq!(text(assets, "string/hello"), "Hallo Welt");
        assert_eq!(text(assets, "string/alias"), "schlicht");
        assert_eq!(text(assets, "dimen/space"), "16.0dip");
    }
}

#[test]
fn styled_text() {
    let assets = assets("plain");
    let value = assets.value(id(&assets, "string/hello"), false, 0).unwrap();
    let spans = assets.pool(0).unwrap().spans(value.value.data);
    assert_eq!(spans.iter().map(|s| (s.tag.as_str(), s.first, s.last)).collect::<Vec<_>>(), [("b", 6, 8)]);
}

#[test]
fn a_shared_library_gets_a_number() {
    let assets = &mut assets("plain");
    assert_eq!(assets.packages(), [(0x7f, "com.example.app"), (2, "com.example.lib")]);
    // Two references: from the app into the library, and inside of the library.
    assert_eq!(text(assets, "string/from_lib"), "from the library");
    let lib_text = assets.find("com.example.lib:string/lib_text", "", "").unwrap();
    assert_eq!(lib_text, 0x0203_0001);
    assert_eq!(assets.name(lib_text).unwrap().to_string(), "com.example.lib:string/lib_text");
    let bag = assets.bag(id(assets, "style/WithLib")).unwrap();
    let keys: Vec<_> = bag.entries.iter().map(|e| (e.key, e.value.data)).collect();
    assert_eq!(keys, [(0x0201_0000, 0x0202_0000), (SIZE, 0x100)]);
}

#[test]
fn names_and_arrays() {
    let assets = &mut assets("compact");
    for name in ["style/Button.Big", "array/names", "xml/box", "plurals/files"] {
        let id = id(assets, name);
        assert_eq!(assets.name(id).unwrap().to_string(), format!("com.example.app:{name}"));
    }
    assert_eq!(assets.find("com.example.app:string/nothing", "", ""), None);
    assert_eq!(
        assets.find("plain", "string", "com.example.app"),
        assets.find("string/plain", "", "com.example.app")
    );
    assert!(
        assets.name(0x7f0a_00ff).is_none() && assets.name(0x0302_0000).is_none() && assets.name(0).is_none()
    );
    let numbers = assets.bag(id(assets, "array/numbers")).unwrap();
    assert_eq!(numbers.entries.iter().map(|e| e.value.data).collect::<Vec<_>>(), [3, 1]);
    // What changes with the configuration.
    let flags = |assets: &AssetManager, name| assets.flags(id(assets, name)).unwrap();
    assert_eq!(flags(assets, "string/plain"), config::change::LOCALE);
    assert_eq!(flags(assets, "integer/count"), 0);
    assert_eq!(assets.locales(false, true).into_iter().collect::<Vec<_>>(), ["de"]);
}

#[test]
fn styles_inherit() {
    let assets = &mut assets("sparse");
    let (big, button) = (id(assets, "style/Button.Big"), id(assets, "style/Button"));
    let bag = assets.bag(big).unwrap();
    let entries: Vec<_> = bag.entries.iter().map(|e| (e.key, e.style)).collect();
    assert_eq!(entries, [(LABEL, button), (SIZE, big), (TINT, big)]);
    assert_eq!(*assets.style_chain(big), [big, button]);
    assert_eq!(assets.parent(big), Some(button));
}

#[test]
fn themes() {
    let assets = &mut assets("plain");
    let mut theme = Theme::new();
    theme.apply(assets, id(assets, "style/Theme.Dark"), true).unwrap();
    assert_eq!(theme.get(OTHER).unwrap().value.data, 0xff11_1111);
    assert_eq!(theme.get(MODE).unwrap().value.data, 2);
    // Without force, nothing changes. With force, `@null` replaces the value. It is written as a reference to 0.
    let clear = id(assets, "style/Clear");
    theme.apply(assets, clear, false).unwrap();
    assert_eq!(theme.get(MODE).unwrap().value.data, 2);
    theme.apply(assets, clear, true).unwrap();
    assert_eq!(theme.get(MODE).unwrap().value, Value::reference(0));
    assert!(!theme.style_attributes(assets, None, 0, 0, &[MODE])[0].is_set());
    assert!(theme.apply(assets, id(assets, "string/plain"), true).is_none());

    let mut copy = Theme::new();
    let mut other = AssetManager::new();
    // The library is first here, but it was loaded before in another place.
    other.set_apks(vec![assets.apks()[1].clone(), assets.apks()[0].clone()]);
    copy.copy_from(&other, &theme, assets);
    assert_eq!(copy.get(OTHER).unwrap().value.data, 0xff11_1111);
    assert_eq!(copy.get(LABEL).unwrap().cookie, Some(1));
}

#[test]
fn attributes_of_a_view() {
    let assets = &mut assets("plain");
    let mut theme = Theme::new();
    theme.apply(assets, id(assets, "style/Theme"), true).unwrap();
    let (cookie, file) = assets.open("res/xml/box.xml").unwrap();
    let document = Arc::new(Document::with_refs(file.data, assets.refs(cookie)).unwrap());
    let mut parser = document.parse();
    while parser.next_event().unwrap() != Event::StartTag {}
    assert_eq!(parser.name().as_deref(), Some("box"));
    let attributes = [LABEL, MODE, OTHER, SIZE, TINT];
    let button_style = id(assets, "attr/buttonStyle");
    let styled = |theme: &Theme, assets: &mut AssetManager, xml: &xml::Parser| -> Vec<Option<String>> {
        let values = theme.style_attributes(assets, Some(xml), button_style, 0, &attributes);
        let text = |v: &Styled| assets.text(&v.selected).or_else(|| v.selected.value.to_text());
        values.iter().map(text).collect()
    };
    let some = |texts: [&str; 5]| texts.map(|t| Some(t.to_owned())).to_vec();
    // The label comes from the style in the XML, the size too, although the default style has another one.
    assert_eq!(styled(&theme, assets, &parser), some(["button", "2", "#ff0000ff", "4.0dip", "#ff0000ff"]));
    while parser.next_event().unwrap() != Event::StartTag {}
    // `@null` in the XML ends the search. A text of the XML is in the pool of the file, so it has no APK.
    let inner = theme.style_attributes(assets, Some(&parser), button_style, 0, &attributes);
    assert_eq!((inner[0].selected.value.kind, inner[0].selected.cookie), (kind::STRING, None));
    assert_eq!(parser.document().pool().get(inner[0].selected.value.data).as_deref(), Some("own"));
    assert_eq!(inner[3].selected.value.to_text().as_deref(), Some("8.0dip"));
    assert!(!inner[4].is_set());
    assert_eq!(xml_attributes(assets, &parser, &[LABEL])[0].selected.value.kind, kind::STRING);
}

#[test]
fn damaged_tables_give_errors_only() {
    for name in ["app-plain", "app-sparse", "app-compact", "lib"] {
        let good = apk(name).open_file("resources.arsc").unwrap().data.to_vec();
        for at in 0..good.len() {
            let mut data = good.clone();
            data[at] ^= [0xff, 0x01, 0x80][at % 3];
            let Ok(table) = ApkAssets::from_table(data.into(), Usage::default()) else { continue };
            let mut assets = AssetManager::new();
            assets.set_apks(vec![Arc::new(table)]);
            assets.set_config(device("de-DE", 600));
            for id in (1..14).flat_map(|t| (0..3).map(move |e| 0x7f00_0000 | t << 16 | e)) {
                let _ = assets.bag(id);
                let _ = assets.name(id);
                if let Some(mut value) = assets.value(id, true, 0) {
                    let _ = assets.resolve(&mut value);
                    let _ = assets.text(&value);
                }
            }
        }
    }
}

#[test]
fn damaged_xml_gives_errors_only() {
    let good = apk("app-plain").open_file("res/xml/box.xml").unwrap().data.to_vec();
    for at in 0..good.len() {
        for change in [0x01, 0x80, 0xff] {
            let mut data = good.clone();
            data[at] ^= change;
            let Ok(document) = Document::new(data.into()) else { continue };
            let mut parser = Arc::new(document).parse();
            while let Ok(event) = parser.next_event() {
                if event == Event::EndDocument {
                    break;
                }
                let _ = (parser.name(), parser.text(), parser.line());
                for n in 0..parser.attribute_count().min(50) {
                    let _ = (parser.attribute_text(n), parser.attribute_id(n));
                }
            }
        }
    }
}

/// Facts that every Android phone gives.
#[test]
fn framework_resources() {
    let Ok(image) = std::env::var("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let usage = Usage { system: true, ..Usage::default() };
    let file = std::path::Path::new(&image).join("framework-res.apk");
    let framework = Arc::new(ApkAssets::open(file, None, usage).unwrap());
    let mut assets = AssetManager::new();
    assets.set_apks(vec![framework]);
    let text = |assets: &mut AssetManager, id: u32, locale: &str| {
        assets.set_config(device(locale, 411));
        let mut value = assets.value(id, false, 0).unwrap();
        assets.resolve(&mut value).unwrap();
        assets.text(&value).unwrap()
    };
    // android.R.string.cancel
    for (locale, expected) in
        [("en-US", "Cancel"), ("de-DE", "Abbrechen"), ("fr-CA", "Annuler"), ("ja-JP", "キャンセル")]
    {
        assert_eq!(text(&mut assets, 0x0104_0000, locale), expected);
    }
    assets.set_config(device("en-US", 411));
    // android.R.style.Theme_Material_Light and android.R.attr.isLightTheme, colorAccent, textColorPrimary
    let mut theme = Theme::new();
    theme.apply(&mut assets, 0x0103_0237, true).unwrap();
    assert_eq!(assets.name(0x0103_0237).unwrap().to_string(), "android:style/Theme.Material.Light");
    let mut light = theme.get(assets.find("android:attr/isLightTheme", "", "").unwrap()).unwrap();
    assets.resolve(&mut light).unwrap();
    assert_eq!(light.value.data, u32::MAX);
    let mut accent = theme.get(0x0101_0435).unwrap();
    assets.resolve(&mut accent).unwrap();
    assert!(accent.value.is_int(), "{accent:?}");
    assert!(assets.locales(false, true).len() > 80);
}

#[test]
fn a_platform_can_have_files_beside_its_apk() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/res/fixtures/app-plain.zip");
    let folder = std::env::temp_dir().join(format!("bareapk-beside-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("a.apk.parts/res/raw")).unwrap();
    std::fs::copy(source, folder.join("a.apk")).unwrap();
    std::fs::write(folder.join("a.apk.parts/res/raw/late.txt"), "late").unwrap();
    let open = |system| {
        let usage = Usage { system, ..Usage::default() };
        ApkAssets::open(folder.join("a.apk"), None, usage).unwrap()
    };
    let (platform, app) = (open(true), open(false));
    let late = platform.open_file("res/raw/late.txt").unwrap();
    assert_eq!((&late.data[..], late.mapped_at), (&b"late"[..], None));
    assert!(platform.open_file("AndroidManifest.xml").is_ok());
    for name in ["res/raw/other.txt", "../a.apk", "res/raw"] {
        assert!(platform.open_file(name).is_err(), "{name}");
    }
    assert!(app.open_file("res/raw/late.txt").is_err(), "only the platform has such a folder");
    std::fs::remove_dir_all(folder).unwrap();
}
