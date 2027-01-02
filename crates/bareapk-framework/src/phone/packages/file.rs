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
const FILL_COLOR: u32 = 0x0101_0404;
const PATH_DATA: u32 = 0x0101_0405;
/// Resources of an icon that has two layers, see [`contents`].
const BACKGROUND: u32 = 0x7f03_0000;
const FOREGROUND: u32 = 0x7f04_0000;
/// The side of such an icon in dp. A home screen shows its middle.
const SIDE: u32 = 108;
/// The side of an icon on a home screen in dp, and the dots per inch for which a dp is a dot.
const SHOWN: u32 = 48;
const USUAL_DENSITY: u32 = 160;

/// An icon in a light tone that has the color and the pattern of the name of its app.
fn pattern(package: &str) -> (u32, String) {
    const CELL: u32 = 9;
    const CELLS: u32 = 5;
    const FROM: u32 = (SIDE - CELL * CELLS) / 2;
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
    let mut path = String::new();
    for row in 0..CELLS {
        for column in 0..CELLS {
            // The right half is the left one in a mirror. The middle is always there, so no icon is empty.
            let bit = row * 3 + column.min(CELLS - 1 - column);
            let is_middle = row == CELLS / 2 && column == CELLS / 2;
            if is_middle || hash >> (20 + bit) & 1 == 1 {
                let (x, y) = (FROM + column * CELL, FROM + row * CELL);
                path += &format!("M{x},{y}h{CELL}v{CELL}h-{CELL}z");
            }
        }
    }
    (COLORS[(hash >> 48) as usize % COLORS.len()], path)
}

fn layers() -> Element {
    let layer = |tag: &str, id| Element::new(tag).with_resource(DRAWABLE, "drawable", id, None);
    Element::new("adaptive-icon")
        .with_child(layer("background", BACKGROUND))
        .with_child(layer("foreground", FOREGROUND))
}

fn vector(path: &str) -> Element {
    // Whole dp, as `TypedValue` has them.
    const DP: u32 = 1;
    let side = Value { kind: kind::DIMENSION, data: SIDE << 8 | DP };
    let port = Value { kind: kind::FLOAT, data: (SIDE as f32).to_bits() };
    let white = Value { kind: kind::INT_COLOR_ARGB8, data: u32::MAX };
    Element::new("vector")
        .with_value(HEIGHT, "height", side)
        .with_value(WIDTH, "width", side)
        .with_value(VIEWPORT_WIDTH, "viewportWidth", port)
        .with_value(VIEWPORT_HEIGHT, "viewportHeight", port)
        .with_child(
            Element::new("path")
                .with_value(FILL_COLOR, "fillColor", white)
                .with_text(PATH_DATA, "pathData", path),
        )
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
    let (color, path) = pattern(package);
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
            one("color", "ic_launcher_background", Content::Color(color)),
            one("drawable", "ic_launcher_foreground", Content::Text(VECTOR)),
            one("xml", "method", Content::Text(METHOD)),
        ],
    );
    let apk = zip(&[
        ("AndroidManifest.xml", &xml(manifest)),
        ("resources.arsc", &table),
        (name, &picture),
        (VECTOR, &xml(&vector(&path))),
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
