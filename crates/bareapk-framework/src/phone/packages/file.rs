//! The APK of an app that is only an entry. An app can read the label and the icon of another one only from its file, so there is one. It
//! is made when somebody opens it.

use std::path::Path;
use std::sync::Arc;

use bareapk_apk::manifest::Element;
use bareapk_apk::res::{Value, kind};
use bareapk_apk::write::{Content, Resource, Signer, resources, xml, zip};
use bareapk_os::{Errno, MadeFile};

use super::{Apps, Listed};

/// `R.attr` of the platform.
const DRAWABLE: u32 = 0x0101_0199;
const HEIGHT: u32 = 0x0101_0155;
const WIDTH: u32 = 0x0101_0159;
const VIEWPORT_WIDTH: u32 = 0x0101_0402;
const VIEWPORT_HEIGHT: u32 = 0x0101_0403;
const PATH_DATA: u32 = 0x0101_0405;
const STROKE_COLOR: u32 = 0x0101_0406;
const STROKE_WIDTH: u32 = 0x0101_0407;
const LINE_CAP: u32 = 0x0101_040b;
const LINE_JOIN: u32 = 0x0101_040c;
const TRANSLATE_X: u32 = 0x0101_045a;
const TRANSLATE_Y: u32 = 0x0101_045b;
/// `strokeLineCap` and `strokeLineJoin`.
const ROUND: i32 = 1;
/// Resources of an icon that has two layers, see [`contents`].
const BACKGROUND: u32 = 0x7f03_0000;
const FOREGROUND: u32 = 0x7f04_0000;
/// The side of such an icon in dp. A home screen shows its middle.
const SIDE: u32 = 108;
/// The side of an icon on a home screen in dp, and the dots per inch for which a dp is a dot.
const SHOWN: u32 = 48;
const USUAL_DENSITY: u32 = 160;

/// The capital letters as lines, each in a field of 12 x 16.
const LETTERS: [&str; 26] = [
    "M0,16L6,0L12,16M2.3,10H9.7",
    "M1,7.5H6.5A3.75,3.75 0 0 0 6.5,0H1V16H7A4.25,4.25 0 0 0 7,7.5",
    "M11.5,3A6,8 0 1 0 11.5,13",
    "M1,0V16H4.5A7,8 0 0 0 4.5,0Z",
    "M11,0H1V16H11M1,7.5H9",
    "M11,0H1V16M1,7.5H9",
    "M11.5,3A6,8 0 1 0 11.5,13V8.5H7",
    "M1,0V16M11,0V16M1,7.5H11",
    "M6,0V16",
    "M9,0V11.5A4,4.5 0 0 1 1,11.5",
    "M1,0V16M11,0L1,9.5M4.5,6.5L11,16",
    "M1,0V16H10.5",
    "M0,16V0L6,10L12,0V16",
    "M1,16V0L11,16V0",
    RING,
    "M1,16V0H7A4.25,4.25 0 0 1 7,8.5H1",
    "M6,0A6,8 0 1 0 6,16A6,8 0 1 0 6,0M7.5,11.5L12,16.5",
    "M1,16V0H7A4.25,4.25 0 0 1 7,8.5H1M6.5,8.5L11,16",
    "M10.5,2.5A4.75,4 0 0 0 6,0A4.5,3.9 0 0 0 6,7.8A4.5,4.1 0 0 1 6,16A5,4 0 0 1 1,13",
    "M0,0H12M6,0V16",
    "M1,0V10.5A5,5.5 0 0 0 11,10.5V0",
    "M0,0L6,16L12,0",
    "M0,0L3,16L6,5L9,16L12,0",
    "M1,0L11,16M11,0L1,16",
    "M0,0L6,8.5L12,0M6,8.5V16",
    "M1,0H11L1,16H11",
];
/// The letter O, and the sign for a name without any of these letters.
const RING: &str = "M6,0A6,8 0 1 0 6,16A6,8 0 1 0 6,0";

/// The color of an icon, which the name of the app decides.
fn color(package: &str) -> u32 {
    const COLORS: [u32; 12] = [
        0xff1e_88e5,
        0xff43_a047,
        0xfff4_511e,
        0xff8e_24aa,
        0xff00_897b,
        0xffd8_1b60,
        0xff39_49ab,
        0xfffb_8c00,
        0xff00_acc1,
        0xff6d_4c41,
        0xff54_6e7a,
        0xff7c_b342,
    ];
    let hash = package.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    COLORS[(hash >> 48) as usize % COLORS.len()]
}

/// The first letter of a label. A label in another script has that of the last part of the package.
fn letter(package: &str, label: &str) -> &'static str {
    let last = package.rsplit('.').next().unwrap_or_default();
    let first = [label, last].into_iter().filter_map(|text| text.chars().next());
    let known =
        first.filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase() as usize - 'A' as usize);
    known.map(|at| LETTERS[at]).next().unwrap_or(RING)
}

fn layers() -> Element {
    let layer = |tag: &str, id| Element::new(tag).with_resource(DRAWABLE, "drawable", id, None);
    Element::new("adaptive-icon")
        .with_child(layer("background", BACKGROUND))
        .with_child(layer("foreground", FOREGROUND))
}

/// A letter in the middle of the layer.
fn vector(letter: &str) -> Element {
    // Whole dp, as `TypedValue` has them.
    const DP: u32 = 1;
    /// The side of the layer in units of a letter. So a letter is a third of it, which is half of what a home screen shows.
    const UNITS: f32 = 48.0;
    let float = |value: f32| Value { kind: kind::FLOAT, data: value.to_bits() };
    let side = Value { kind: kind::DIMENSION, data: SIDE << 8 | DP };
    let white = Value { kind: kind::INT_COLOR_ARGB8, data: u32::MAX };
    let line = Element::new("path")
        .with_text(PATH_DATA, "pathData", letter)
        .with_value(STROKE_COLOR, "strokeColor", white)
        .with_value(STROKE_WIDTH, "strokeWidth", float(2.5))
        .with_int(LINE_CAP, "strokeLineCap", ROUND)
        .with_int(LINE_JOIN, "strokeLineJoin", ROUND);
    let group = Element::new("group")
        .with_value(TRANSLATE_X, "translateX", float((UNITS - 12.0) / 2.0))
        .with_value(TRANSLATE_Y, "translateY", float((UNITS - 16.0) / 2.0))
        .with_child(line);
    Element::new("vector")
        .with_value(HEIGHT, "height", side)
        .with_value(WIDTH, "width", side)
        .with_value(VIEWPORT_WIDTH, "viewportWidth", float(UNITS))
        .with_value(VIEWPORT_HEIGHT, "viewportHeight", float(UNITS))
        .with_child(group)
}

/// The name that a picture has in an APK, by its first bytes. None for a file that is no picture.
fn name_of(picture: &[u8]) -> Option<&'static str> {
    Some(match picture {
        [0x89, b'P', b'N', b'G', ..] => "res/mipmap/ic_launcher.png",
        [0xff, 0xd8, 0xff, ..] => "res/mipmap/ic_launcher.jpg",
        [b'G', b'I', b'F', b'8', ..] => "res/mipmap/ic_launcher.gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "res/mipmap/ic_launcher.webp",
        _ => return None,
    })
}

/// Reads the icon that somebody gave for an app. The error says what is wrong with the file.
pub(super) fn picture(file: &Path) -> Result<(&'static str, Vec<u8>), String> {
    let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
    let name = name_of(&bytes).ok_or("it is no PNG, JPEG, WebP or GIF picture")?;
    Ok((name, bytes))
}

/// The density with which a picture has the size of an icon.
fn density(picture: &[u8]) -> u16 {
    // The width of a PNG is in its first part. Others are as sharp as on a phone with the finest screen.
    const FINEST: u32 = 640;
    let is_png = picture.starts_with(&[0x89, b'P', b'N', b'G']);
    let width = picture.get(16..20).filter(|_| is_png).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    width.map_or(FINEST, |width| {
        (width.saturating_mul(USUAL_DENSITY) / SHOWN).clamp(USUAL_DENSITY, 4 * FINEST)
    }) as u16
}

/// The whole file. Its resources have the IDs that [`describe`](super::describe) names.
pub(super) fn contents(
    package: &str,
    label: &str,
    manifest: &Element,
    icon: Option<&Path>,
    signs: bool,
) -> Vec<u8> {
    const LAYERS: &str = "res/mipmap/ic_launcher.xml";
    const VECTOR: &str = "res/drawable/ic_launcher_foreground.xml";
    const METHOD: &str = "res/xml/method.xml";
    // The file can be gone since the start of the session. Then the app has the icon of one without a picture.
    let given = icon.and_then(|icon| picture(icon).ok());
    let (name, picture) = given.unwrap_or_else(|| (LAYERS, xml(&layers())));
    let density = if name == LAYERS { 0 } else { density(&picture) };
    let one = |kind, name, content| Resource { kind, name, density: 0, content };
    let table = resources(
        package,
        &[
            one("string", "app_name", Content::Text(label)),
            Resource { kind: "mipmap", name: "ic_launcher", density, content: Content::Text(name) },
            one("color", "ic_launcher_background", Content::Color(color(package))),
            one("drawable", "ic_launcher_foreground", Content::Text(VECTOR)),
            one("xml", "method", Content::Text(METHOD)),
        ],
    );
    let apk = zip(&[
        ("AndroidManifest.xml", &xml(manifest)),
        ("resources.arsc", &table),
        (name, &picture),
        (VECTOR, &xml(&vector(letter(package, label)))),
        (METHOD, &xml(&Element::new("input-method"))),
    ]);
    if signs { Signer::of(package).sign(apk) } else { apk }
}

/// The file of an app at its place in the phone.
pub(super) struct AppFile {
    pub apps: Arc<Apps>,
    pub package: String,
    pub path: String,
}

impl AppFile {
    /// Runs `read` with the contents. An app that has gone, or that has moved with a new version, has no file here any more.
    fn with<T>(&self, read: impl FnOnce(&[u8]) -> T) -> bareapk_os::Result<T> {
        let app = self.apps.now(&self.package).filter(|app| app.apks.iter().any(|apk| apk.path == self.path));
        let app = app.ok_or(Errno::ENOENT)?;
        let listed: &Listed = app.listed.as_deref().ok_or(Errno::ENOENT)?;
        Ok(read(listed.file(&app)))
    }
}

impl MadeFile for AppFile {
    fn size(&self) -> bareapk_os::Result<u64> {
        self.with(|bytes| bytes.len() as u64)
    }

    fn read(&self, buf: &mut [u8], at: u64) -> bareapk_os::Result<usize> {
        self.with(|bytes| {
            let rest = usize::try_from(at).ok().and_then(|at| bytes.get(at..)).unwrap_or_default();
            let count = rest.len().min(buf.len());
            buf[..count].copy_from_slice(&rest[..count]);
            count
        })
    }
}

#[cfg(test)]
mod tests {
    use bareapk_apk::manifest::attr;
    use bareapk_apk::res::{ApkAssets, AssetManager, Usage};
    use bareapk_apk::{sign, zip::Archive};

    use super::super::describe::{ICON, LABEL};
    use super::*;

    #[test]
    fn an_icon_has_the_size_of_an_icon() {
        let mut png = [0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R'].to_vec();
        png.extend(192u32.to_be_bytes());
        assert_eq!((name_of(&png), density(&png)), (Some("res/mipmap/ic_launcher.png"), 640));
        assert_eq!((name_of(b"<svg/>"), density(&[0xff, 0xd8, 0xff])), (None, 640));
    }

    #[test]
    fn an_icon_has_the_first_letter() {
        assert_eq!(letter("org.example.notes", "Zettel"), LETTERS[25]);
        assert_eq!(letter("org.example.notes", "\u{30e1}\u{30e2}"), LETTERS[13]);
        assert_eq!(letter("org.example._1", "1"), RING);
    }

    #[test]
    fn a_file_has_the_label_and_a_signature() {
        let manifest = Element::new("manifest").with_plain("package", "com.example").with_child(
            Element::new("application").with_resource(attr::LABEL, "label", LABEL, None).with_resource(
                attr::ICON,
                "icon",
                ICON,
                None,
            ),
        );
        let file = contents("com.example", "Example", &manifest, None, true);
        let archive = Archive::new(file.into()).unwrap();
        assert_eq!(sign::verify(&archive, 34).unwrap(), Signer::of("com.example").signature());
        let mut assets = AssetManager::new();
        assets.set_apks(vec![Arc::new(ApkAssets::from_archive(archive, None, Usage::default()).unwrap())]);
        let root = Element::read(&mut assets, 0).unwrap();
        let text = |id| root.child("application").unwrap().attributes.text(id);
        assert_eq!(text(attr::LABEL).as_deref(), Some("Example"));
        let icon = text(attr::ICON).unwrap();
        assert!(assets.open_in(0, &icon).is_ok(), "{icon}");
    }
}
