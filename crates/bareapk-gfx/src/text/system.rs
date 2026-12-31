//! The fonts of a platform folder, described by `fonts.xml` or `font_fallback.xml`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use quick_xml::events::{BytesStart, Event};

use super::family::{FontCollection, FontEntry, FontFamily, FontStyle, Typeface, Variant};
use super::font::Variation;
use super::host::HostFonts;
use super::locale::LocaleList;

/// Why the fonts of a platform cannot be used.
#[derive(Debug)]
pub enum FontConfigError {
    Read(PathBuf, std::io::Error),
    Xml(String),
    /// There is no family with a name that can be opened.
    NoFonts(PathBuf),
}

impl fmt::Display for FontConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontConfigError::Read(p, e) => write!(f, "cannot read {}: {e}", p.display()),
            FontConfigError::Xml(e) => write!(f, "the font list is broken: {e}"),
            FontConfigError::NoFonts(p) => write!(f, "no usable font in {}", p.display()),
        }
    }
}

impl std::error::Error for FontConfigError {}

/// A font in the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontConfig {
    pub file: String,
    pub index: u32,
    pub weight: u16,
    pub italic: bool,
    pub variations: Vec<Variation>,
    /// Only a fallback for the family with this name.
    pub fallback_for: Option<String>,
    pub postscript_name: Option<String>,
}

/// A family in the list. Families without a name are fallbacks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FamilyConfig {
    pub name: Option<String>,
    pub languages: String,
    pub variant: Variant,
    pub fonts: Vec<FontConfig>,
}

/// Another name for a family, or for one weight of it.
#[derive(Clone, Debug, PartialEq)]
pub struct AliasConfig {
    pub name: String,
    pub to: String,
    pub weight: Option<u16>,
}

/// The whole list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontList {
    pub families: Vec<FamilyConfig>,
    pub aliases: Vec<AliasConfig>,
}

impl FontList {
    pub fn parse(xml: &str) -> Result<FontList, FontConfigError> {
        let mut reader = quick_xml::Reader::from_str(xml);
        let bad = |e: &dyn fmt::Display| FontConfigError::Xml(e.to_string());
        let mut list = FontList::default();
        let mut family: Option<FamilyConfig> = None;
        let mut font: Option<FontConfig> = None;
        loop {
            let event = reader.read_event().map_err(|e| bad(&e))?;
            let (tag, empty) = match &event {
                Event::Start(t) => (Some(t), false),
                Event::Empty(t) => (Some(t), true),
                _ => (None, false),
            };
            if let Some(t) = tag {
                let get = |name: &str| attribute(t, name);
                match t.name().as_ref() {
                    "family" => {
                        let f = FamilyConfig {
                            name: get("name"),
                            languages: get("lang")
                                .unwrap_or_default()
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(","),
                            variant: match get("variant").as_deref() {
                                Some("compact") => Variant::Compact,
                                Some("elegant") => Variant::Elegant,
                                _ => Variant::Default,
                            },
                            fonts: Vec::new(),
                        };
                        // The platform keeps some fonts only for old apps that open the file.
                        if !empty && get("ignore").as_deref() != Some("true") {
                            family = Some(f);
                        }
                    }
                    "font" if !empty => {
                        font = Some(FontConfig {
                            index: get("index").and_then(|v| v.parse().ok()).unwrap_or(0),
                            weight: get("weight").and_then(|v| v.parse().ok()).unwrap_or(400),
                            italic: get("style").as_deref() == Some("italic"),
                            fallback_for: get("fallbackFor"),
                            postscript_name: get("postScriptName"),
                            ..FontConfig::default()
                        });
                    }
                    "axis" => {
                        if let (Some(f), Some(tag), Some(value)) =
                            (&mut font, get("tag"), get("stylevalue").and_then(|v| v.parse().ok()))
                            && let Ok(tag) = tag.as_bytes().try_into()
                        {
                            f.variations.push(Variation { tag, value });
                        }
                    }
                    "alias" => {
                        if let (Some(name), Some(to)) = (get("name"), get("to")) {
                            let weight = get("weight").and_then(|v| v.parse().ok());
                            list.aliases.push(AliasConfig { name, to, weight });
                        }
                    }
                    _ => {}
                }
            }
            match event {
                Event::Text(t) => {
                    if let Some(f) = &mut font {
                        f.file.push_str(t.trim());
                    }
                }
                Event::End(t) => match t.name().as_ref() {
                    "font" => {
                        if let (Some(f), Some(family)) = (font.take(), &mut family) {
                            family.fonts.push(f);
                        }
                    }
                    "family" => list.families.extend(family.take()),
                    _ => {}
                },
                Event::Eof => return Ok(list),
                _ => {}
            }
        }
    }
}

fn attribute(t: &BytesStart<'_>, name: &str) -> Option<String> {
    let a = t.try_get_attribute(name).ok()??;
    let v = a.value.into_owned();
    (!v.is_empty()).then_some(v)
}

/// All typefaces of the platform by name.
#[derive(Clone, Debug)]
pub struct SystemFonts {
    typefaces: BTreeMap<String, Named>,
    default: Typeface,
}

/// A typeface with the style of its family. Another name for one weight of a family has that weight, but the style of the
/// family.
#[derive(Clone, Debug)]
struct Named {
    face: Typeface,
    style: FontStyle,
}

impl SystemFonts {
    /// Reads the list and finds the files in `fonts`. Nothing else is opened before it is needed.
    pub fn load(
        list: &FontList,
        fonts: &Path,
        host: Option<Arc<HostFonts>>,
    ) -> Result<SystemFonts, FontConfigError> {
        let mut chains: Vec<(String, Vec<Arc<FontFamily>>)> = Vec::new();
        let entry = |f: &FontConfig| {
            let style = FontStyle::new(f.weight, f.italic);
            Arc::new(FontEntry::file(fonts.join(&f.file), f.index, f.variations.clone(), style))
        };
        let exists = |f: &&FontConfig| fonts.join(&f.file).is_file();
        for f in list.families.iter() {
            let Some(name) = &f.name else { continue };
            let entries: Vec<_> = f.fonts.iter().filter(exists).map(entry).collect();
            let locales = LocaleList::new(&f.languages);
            if let Some(family) = FontFamily::new(entries, locales, f.variant, false, true) {
                chains.push((name.clone(), vec![family]));
            }
        }
        // The first family of the list stands behind the one that a typeface is named after, before all others.
        if let Some(first) = list.families.first().and_then(|f| f.name.as_ref())
            && let Some((_, chain)) = chains.iter().find(|(name, _)| name == first)
        {
            let own = &chain[0];
            let behind =
                FontFamily::new(own.fonts().to_vec(), own.locales().clone(), own.variant(), false, false);
            let others = chains.iter_mut().filter(|(name, _)| name != first);
            others.for_each(|(_, chain)| chain.extend(behind.clone()));
        }
        for f in list.families.iter().filter(|f| f.name.is_none()) {
            let locales = LocaleList::new(&f.languages);
            let make = |wanted: Option<&str>| {
                let entries: Vec<_> = f
                    .fonts
                    .iter()
                    .filter(|x| x.fallback_for.as_deref() == wanted)
                    .filter(exists)
                    .map(entry)
                    .collect();
                FontFamily::new(entries, locales.clone(), f.variant, false, false)
            };
            let common = make(None);
            for (name, chain) in &mut chains {
                chain.extend(make(Some(name)).or_else(|| common.clone()));
            }
        }
        let mut typefaces = BTreeMap::new();
        let mut default = None;
        for (name, chain) in chains {
            let style = chain[0].closest_style(FontStyle::default()).unwrap_or_default();
            let Some(c) = FontCollection::new(chain, host.clone()) else { continue };
            let face = Typeface::new(c, style);
            if default.is_none() || name == "sans-serif" {
                default = Some(face.clone());
            }
            typefaces.insert(name, Named { face, style });
        }
        for a in &list.aliases {
            if let Some(t) = typefaces.get(&a.to) {
                let mut t: Named = t.clone();
                if let Some(w) = a.weight {
                    t.face.base_weight = w;
                    t.face.style.weight = w;
                }
                typefaces.entry(a.name.clone()).or_insert(t);
            }
        }
        let default = default.ok_or_else(|| FontConfigError::NoFonts(fonts.to_owned()))?;
        Ok(SystemFonts { typefaces, default })
    }

    /// Opens the fonts of a platform folder (`etc/fonts.xml` and `fonts/`).
    pub fn open(image: &Path, host: Option<Arc<HostFonts>>) -> Result<SystemFonts, FontConfigError> {
        let mut last = None;
        for name in ["font_fallback.xml", "fonts.xml"] {
            let path = image.join("etc").join(name);
            match std::fs::read_to_string(&path) {
                Ok(xml) => return SystemFonts::load(&FontList::parse(&xml)?, &image.join("fonts"), host),
                Err(e) => last = Some(FontConfigError::Read(path, e)),
            }
        }
        Err(last.unwrap_or_else(|| FontConfigError::NoFonts(image.to_owned())))
    }

    /// The typeface that text has when nobody chooses one.
    pub fn default_typeface(&self) -> &Typeface {
        &self.default
    }

    pub fn typeface(&self, name: &str) -> Option<&Typeface> {
        self.typefaces.get(name).map(|t| &t.face)
    }

    /// All typefaces in the order of their names, each with the style of its family.
    pub fn typefaces(&self) -> impl Iterator<Item = (&str, &Typeface, FontStyle)> {
        self.typefaces.iter().map(|(name, t)| (name.as_str(), &t.face, t.style))
    }

    /// The families of all typefaces, each one once.
    pub fn families(&self) -> Vec<Arc<FontFamily>> {
        let mut out: Vec<Arc<FontFamily>> = Vec::new();
        for family in self.typefaces.values().flat_map(|t| t.face.fonts.families()) {
            if !out.iter().any(|own| Arc::ptr_eq(own, family)) {
                out.push(family.clone());
            }
        }
        out
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.typefaces.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read() {
        let list = FontList::parse(
            r#"<?xml version="1.0"?><familyset version="23">
            <family name="sans-serif">
              <font weight="100" style="normal" postScriptName="X">A.ttf<axis tag="wght" stylevalue="100"/></font>
              <font weight="400" style="italic">A.ttf</font>
            </family>
            <alias name="sans-serif-thin" to="sans-serif" weight="100"/>
            <family lang="und-Arab" variant="elegant"><font weight="400" index="2" fallbackFor="serif"> B.ttc </font></family>
            </familyset>"#,
        )
        .unwrap();
        assert_eq!(list.families.len(), 2);
        assert_eq!(list.families[0].fonts[0].variations, [Variation { tag: *b"wght", value: 100.0 }]);
        assert!(list.families[0].fonts[1].italic);
        let b = &list.families[1];
        assert_eq!((b.variant, b.fonts[0].index, b.fonts[0].file.as_str()), (Variant::Elegant, 2, "B.ttc"));
        assert_eq!(list.aliases[0].weight, Some(100));
        assert!(FontList::parse("<familyset><family></font>").is_err());
        assert!(SystemFonts::load(&list, Path::new("/nowhere"), None).is_err());
    }

    #[test]
    fn the_first_family_stands_behind_each_named_one() {
        let folder = std::env::temp_dir().join(format!("bareapk-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let family = |name: &str, file: &str| {
            std::fs::write(folder.join(file), "").unwrap();
            format!(r#"<family{name}><font weight="400" style="normal">{file}</font></family>"#)
        };
        let families = [
            family(r#" name="sans-serif""#, "A.ttf"),
            family(r#" name="serif""#, "B.ttf"),
            family(r#" lang="und-Arab""#, "C.ttf"),
        ];
        let list = FontList::parse(&format!("<familyset>{}</familyset>", families.concat())).unwrap();
        let fonts = SystemFonts::load(&list, &folder, None).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        let files = |name: &str| -> Vec<String> {
            let families = fonts.typeface(name).unwrap().fonts.families();
            let places = families.iter().flat_map(|f| f.fonts()).filter_map(|f| f.place());
            places.map(|(path, ..)| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(files("sans-serif"), ["A.ttf", "C.ttf"]);
        assert_eq!(files("serif"), ["B.ttf", "A.ttf", "C.ttf"]);
    }
}
