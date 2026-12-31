//! The files of the platform folder that are no code.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use bareapk_apk::zip::Archive;

use super::reach::Code;
use super::sources::{FRAMEWORK, ICU, LIBCORE, NOTO, ROBOTO, TIME_ZONES};
use super::table::Table;
use super::{Result, code, font, icu, reach};
use crate::java_fixtures::{Tools, execute};

/// The density of the pictures: that of most phones.
const DENSITY: u16 = 320;

/// What the device says about its platform. The runtime fills in all other names.
const PROPERTIES: &str = "ro.build.id=UP1A.231105.001
ro.build.version.incremental=1
ro.build.version.sdk=34
ro.build.version.release=14
ro.build.version.release_or_codename=14
ro.build.version.release_or_preview_display=14
ro.build.version.codename=REL
ro.build.version.all_codenames=REL
ro.build.version.known_codenames=Base,Base11,Cupcake,Donut,Eclair,Eclair01,EclairMr1,Froyo,Gingerbread,GingerbreadMr1,Honeycomb,HoneycombMr1,HoneycombMr2,IceCreamSandwich,IceCreamSandwichMr1,JellyBean,JellyBeanMr1,JellyBeanMr2,Kitkat,KitkatWatch,Lollipop,LollipopMr1,M,N,NMr1,O,OMr1,P,Q,R,S,Sv2,Tiramisu,UpsideDownCake
ro.build.version.preview_sdk=0
ro.build.version.security_patch=2023-11-05
ro.build.version.min_supported_target_sdk=28
";

/// The certificate of the platform package. An app can ask who signed it. Nobody has the key.
const CERTIFICATE: &[u8] = include_bytes!("platform.cer");

/// Files that are copied as they are, with their repository.
const COPIES: [(&str, &str, &str); 9] = [
    (FRAMEWORK.name, "data/fonts/DroidSansMono.ttf", "fonts/DroidSansMono.ttf"),
    (FRAMEWORK.name, "data/keyboards/Generic.kl", "input/keylayout/Generic.kl"),
    (FRAMEWORK.name, "data/keyboards/Virtual.kcm", "input/keychars/Virtual.kcm"),
    (NOTO.name, "emoji-compat/font/NotoColorEmojiCompat.ttf", "fonts/NotoColorEmoji.ttf"),
    (
        NOTO.name,
        "notosanssymbols/NotoSansSymbols-Regular-Subsetted.ttf",
        "fonts/NotoSansSymbols-Regular-Subsetted.ttf",
    ),
    (TIME_ZONES.name, "output_data/iana/tzdata", "tz/tz/tzdata"),
    (TIME_ZONES.name, "output_data/android/tzlookup.xml", "tz/tz/tzlookup.xml"),
    (TIME_ZONES.name, "output_data/version/tz_version", "tz/tz/tz_version"),
    (TIME_ZONES.name, "output_data/icu_overlay/icu_tzdata.dat", "tz/icu/icu_tzdata.dat"),
];

/// Resources of the core classes, below the folder where Java finds them.
const CORE_RESOURCES: [(&str, &str); 4] = [
    ("luni/src/main/java", "java/security/security.properties"),
    ("luni/src/main/java", "java/util/logging/logging.properties"),
    ("ojluni/src/main/resources", "calendars.properties"),
    ("ojluni/src/main/resources", "sun/nio/cs/standard-charsets"),
];

/// The settings for cryptography.
const PROVIDERS: &str = "java/security/security.properties";
/// The picture behind a home screen, which this device does not have.
const WALLPAPER: &str = "/default_wallpaper.";

/// Parts of the JAR that are no resources of its classes, or that a phone in English does not ask for.
const LEFT_OUT: [&str; 7] = [
    "META-INF/",
    "android/icu/impl/data/",
    "assets/",
    "com/android/i18n/phonenumbers/",
    "com/android/internal/telephony/",
    "com/android/server/",
    "usr/",
];

pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, data).map_err(|e| format!("cannot write {}: {e}", path.display()).into())
}

/// Puts the files of a folder into an archive without compression, because the whole folder is compressed later.
fn pack(tools: &Tools, from: &Path, to: &Path) -> Result<()> {
    let plain = to.with_extension("part");
    execute(
        Command::new(tools.java.join("jar"))
            .args(["--create", "--no-manifest", "--no-compress", "--date=1980-01-01T00:00:02Z", "--file"])
            .arg(&plain)
            .arg("-C")
            .arg(from)
            .arg("."),
    )?;
    execute(Command::new(tools.android.join("zipalign")).args(["-f", "4"]).arg(&plain).arg(to))?;
    std::fs::remove_file(plain)?;
    Ok(())
}

/// `framework-res.apk`: the resources that a phone in English uses. Pictures that few new apps show lie beside it as files of
/// their own, in `framework-res.apk.parts`, and the engine gets one when an app opens it.
fn resources(tools: &Tools, jar: &Archive, code: &Code, work: &Path, to: &Path) -> Result<()> {
    let all = jar.read_name("resources.arsc")?;
    let mut table = Table::read(&all, DENSITY)?;
    let engine = engine_words()?;
    let read = |file: &str| Ok(jar.read_name(file)?.to_vec());
    let wanted = reach::wanted(&table, read, code, |name| engine.contains(name))?;
    table.retain_files(|id, file| wanted.all.contains(&id) && !file.contains(WALLPAPER));
    let files_of = |ids: &BTreeSet<u32>| -> BTreeSet<String> {
        table.values().filter(|(id, _)| ids.contains(id)).filter_map(|(_, value)| table.file(value)).collect()
    };
    let (soon, early) = (files_of(&wanted.soon), files_of(&wanted.early));
    let small = table.write()?;
    let folder = work.join("resources");
    if folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    }
    write(&folder.join("resources.arsc"), &small.table)?;
    let files = small.files.iter().map(String::as_str).filter(|name| jar.contains(name));
    let late = to.join("framework-res.apk.parts");
    for name in files.chain(["AndroidManifest.xml"]) {
        let is_late = is_late(name, &soon, &early);
        write(&if is_late { &late } else { &folder }.join(name), &jar.read_name(name)?)?;
    }
    pack(tools, &folder, &to.join("framework-res.apk"))?;
    std::fs::remove_dir_all(folder)?;
    Ok(())
}

/// Whether a file lies beside the package: a picture that is not needed soon, or anything that only late classes name.
fn is_late(name: &str, soon: &BTreeSet<String>, early: &BTreeSet<String>) -> bool {
    name.starts_with("res/")
        && if name.ends_with(".png") { !soon.contains(name) } else { !early.contains(name) }
}

/// All words between quotes in the source of the engine. It asks for some resources of the platform by such a name.
fn engine_words() -> Result<BTreeSet<String>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/bareapk-framework/src");
    let mut files = Vec::new();
    code::files(&root, ".rs", &mut files)?;
    let mut out = BTreeSet::new();
    for file in files {
        out.extend(std::fs::read_to_string(file)?.split('"').map(str::to_owned));
    }
    Ok(out)
}

/// The files beside the classes that Java code reads with `getResourceAsStream`, and the changes of behavior that depend on
/// the version for which an app was made.
fn class_resources(tools: &Tools, jar: &Archive, sources: &Path, work: &Path, to: &Path) -> Result<()> {
    let folder = work.join("class-resources");
    if folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    }
    let mut changes = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<config>\n");
    for entry in jar.entries() {
        let name = jar.name(&entry);
        if name.ends_with("_compat_config.xml") {
            let text = String::from_utf8(jar.read_checked(&entry)?.to_vec())?;
            for part in text.split("<compat-change").skip(1) {
                let end = part.find('>').ok_or("a list of changes is cut off")?;
                changes += &format!("<compat-change{}/>\n", part[..end].trim_end_matches('/'));
            }
            continue;
        }
        let is_code = [".class", ".uau", "/", ".proto", ".bp"].iter().any(|end| name.ends_with(end));
        // The resources of the platform have folders of their own. The lists of file types lie beside them.
        let is_resource = name.starts_with("res/") && name.matches('/').count() > 1;
        let is_left_out = LEFT_OUT.iter().any(|start| name.starts_with(start)) || !name.contains('/');
        let is_left_out = is_left_out || is_resource;
        if !is_code && !is_left_out {
            write(&folder.join(&*name), &jar.read_checked(&entry)?)?;
        }
    }
    for (base, name) in CORE_RESOURCES {
        let data = std::fs::read(sources.join(LIBCORE.name).join(base).join(name))?;
        write(&folder.join(name), &data)?;
    }
    let settings = folder.join(PROVIDERS);
    let text = std::fs::read_to_string(&settings)?;
    // Those of the sources of the core classes are always there.
    let has = |class: &str| {
        class.starts_with("sun.") || jar.contains(&format!("{}.class", class.replace('.', "/")))
    };
    write(&settings, providers(&text, has).as_bytes())?;
    pack(tools, &folder, &to.join("framework/resources.jar"))?;
    std::fs::remove_dir_all(folder)?;
    write(&to.join("etc/compatconfig/platform.xml"), (changes + "</config>\n").as_bytes())
}

/// Whether an entry of the list asks for italic or narrow letters. [`font::shrink`] takes their shapes out, and the renderer slants
/// letters by itself when a family has none that are italic.
fn has_other_shape(font: &str) -> bool {
    let axis = |tag: &str| font.split(&format!("tag=\"{tag}\" stylevalue=\"")).nth(1)?.split('"').next();
    axis("ital").is_some_and(|value| value != "0") || axis("wdth").is_some_and(|value| value != "100")
}

/// The settings for cryptography without the providers whose classes `has` does not know. Java refuses to start when it cannot
/// load one, and it stops reading at the first number that is missing. The usual key store comes from one of them, and every
/// app that prepares TLS makes one, so another one takes its place.
fn providers(settings: &str, has: impl Fn(&str) -> bool) -> String {
    const START: &str = "security.provider.";
    const USUAL: &str = "com.android.org.bouncycastle.jce.provider.BouncyCastleProvider";
    let settings = if has(USUAL) {
        settings.to_owned()
    } else {
        settings.replace("keystore.type=BKS", "keystore.type=AndroidKeyStore")
    };
    let mut count = 0;
    let line = |line: &str| {
        let Some((_, class)) = line.strip_prefix(START).and_then(|rest| rest.split_once('=')) else {
            return Some(format!("{line}\n"));
        };
        has(class.trim()).then(|| {
            count += 1;
            format!("{START}{count}={class}\n")
        })
    };
    settings.lines().filter_map(line).collect()
}

/// The list of fonts without those that the folder does not have. A family without fonts goes, and so do its other names.
fn font_list(list: &str, has: impl Fn(&str) -> bool) -> Result<String> {
    let mut out = String::new();
    let mut rest = list;
    let mut names = BTreeSet::new();
    // The whole list is a `familyset`.
    let next = |text: &str| ["<family ", "<family>"].iter().filter_map(|tag| text.find(tag)).min();
    while let Some(at) = next(rest) {
        out += &rest[..at];
        let end =
            rest[at..].find("</family>").ok_or("a family of fonts has no end")? + at + "</family>".len();
        let family = &rest[at..end];
        rest = &rest[end..];
        let open = family.find('>').ok_or("a family of fonts has no head")? + 1;
        let (head, body) = (&family[..open], &family[open..family.len() - "</family>".len()]);
        let mut fonts = String::new();
        for font in
            body.split_inclusive("</font>").filter_map(|text| text.find("<font").map(|at| &text[at..]))
        {
            let text = &font[font.find('>').map_or(0, |at| at + 1)..];
            let file = text.split('<').next().unwrap_or_default().trim();
            if has(file) && !has_other_shape(font) {
                fonts += &format!("\n        {font}");
            }
        }
        if !fonts.is_empty() {
            out += &format!("{head}{fonts}\n    </family>");
            names.extend(attribute(head, "name").map(str::to_owned));
        }
    }
    out += rest;
    // An alias stands on a line of its own.
    let is_known = |line: &&str| {
        !line.contains("<alias") || attribute(line, "to").is_some_and(|name| names.contains(name))
    };
    Ok(out
        .lines()
        .filter(is_known)
        .filter(|line| !line.trim().is_empty())
        .map(|l| format!("{l}\n"))
        .collect())
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let value = &tag[tag.find(&format!(" {name}=\""))? + name.len() + 3..];
    value.split('"').next()
}

/// Writes everything but the DEX files. `code` has these, to find the resources that they name.
pub fn make(tools: &Tools, jar: &Archive, code: &Code, sources: &Path, work: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.join("framework"))?;
    for (repository, from, name) in COPIES {
        write(&to.join(name), &std::fs::read(sources.join(repository).join(from))?)?;
    }
    let roboto = std::fs::read(sources.join(ROBOTO.name).join("Roboto-Regular.ttf"))?;
    write(&to.join("fonts/Roboto-Regular.ttf"), &font::shrink(&roboto)?)?;
    resources(tools, jar, code, work, to)?;
    class_resources(tools, jar, sources, work, to)?;
    let data = std::fs::read(sources.join(ICU.name).join("icu4c/source/stubdata/icudt72l.dat"))?;
    let icu = icu::shrink(&data)?;
    write(&to.join("icu/icudt72l.dat"), &icu.package)?;
    for (name, table) in icu.tables {
        write(&to.join("icu/tables").join(name), &table)?;
    }
    let fonts = std::fs::read_to_string(sources.join(FRAMEWORK.name).join("data/fonts/fonts.xml"))?;
    let has = |file: &str| to.join("fonts").join(file).is_file();
    write(&to.join("etc/fonts.xml"), font_list(&fonts, has)?.as_bytes())?;
    write(&to.join("etc/security/platform.cer"), CERTIFICATE)?;
    write(&to.join("etc/build.prop"), PROPERTIES.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_that_are_there_get_new_numbers() {
        let text = "keystore.type=BKS\nsecurity.provider.1=x.One\n# two\nsecurity.provider.2=x.Two\nsecurity.provider.3=x.Three\n";
        let small = providers(text, |class| ["x.One", "x.Three"].contains(&class));
        assert_eq!(
            small,
            "keystore.type=AndroidKeyStore\nsecurity.provider.1=x.One\n# two\nsecurity.provider.2=x.Three\n"
        );
    }

    #[test]
    fn only_fonts_that_are_there_stay() {
        let list = r#"<familyset>
    <!-- first font is default -->
    <family name="sans-serif">
        <font weight="400" style="normal">Roboto-Regular.ttf
          <axis tag="wght" stylevalue="400" />
        </font>
        <font weight="400" style="italic">Other.ttf</font>
        <font weight="700" style="italic">Roboto-Regular.ttf
          <axis tag="ital" stylevalue="1" />
          <axis tag="wdth" stylevalue="100" />
        </font>
    </family>
    <alias name="arial" to="sans-serif" />
    <family name="serif">
        <font weight="400" style="normal">NotoSerif-Regular.ttf</font>
    </family>
    <alias name="times" to="serif" />
</familyset>"#;
        let small = font_list(list, |file| file == "Roboto-Regular.ttf").unwrap();
        assert!(
            small.contains(r#"<axis tag="wght" stylevalue="400" />"#) && small.contains("arial"),
            "{small}"
        );
        assert!(!small.contains("serif-") && !small.contains("times") && !small.contains("Other"), "{small}");
        assert!(!small.contains("italic"), "{small}");
        assert!(!small.contains("name=\"serif\"") && small.ends_with("</familyset>\n"), "{small}");
    }
}
