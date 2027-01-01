//! What the graphics card says about itself to an app: its names, the version, the extensions and the limits. A session has one
//! [`Names`], and every way to ask reads it there. Without a wish it says what we are.

pub(crate) mod known;

#[cfg(feature = "draw")]
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use crate::gl;
use crate::limits::table::{self, Limit, Sense};

/// The newest version of OpenGL ES here.
const NEWEST: u32 = 32;

/// The card of a phone. An absent part has no name of ours in it either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub vendor: Option<String>,
    pub renderer: Option<String>,
    /// It begins with `OpenGL ES 3.2`, `OpenGL ES 3.1` or `OpenGL ES 3.0`.
    pub version: Option<String>,
    pub egl_vendor: Option<String>,
    pub egl_version: Option<String>,
    pub extensions: Option<Vec<String>>,
    pub egl_extensions: Option<Vec<String>>,
    /// By their names, such as `GL_MAX_TEXTURE_SIZE`.
    pub limits: Vec<(String, i64)>,
}

/// A value that does not fit. `place` is the way to it in [`Card`], such as `limits["GL_MAX_TEXTURE_SIZE"]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    pub place: String,
    pub is: String,
    pub must: String,
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is {}. It must {}.", self.place, self.is, self.must)
    }
}

impl std::error::Error for Wrong {}

/// An extension that we cannot do, or a limit that is better than ours, with the name of its list in [`Card`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub list: &'static str,
    pub name: String,
}

#[derive(Debug)]
pub struct Names {
    vendor: String,
    /// None for the name of the device that draws.
    renderer: Option<String>,
    version: u32,
    /// What stands behind the number of the version.
    release: String,
    egl_vendor: String,
    egl_version: String,
    extensions: Option<Vec<String>>,
    egl_extensions: Option<String>,
    /// By their words, where they are not the usual ones.
    limits: HashMap<u32, i64>,
    /// What the phone has and we cannot do. An app does not see it, because engines rely on each name and number.
    missing: Vec<Missing>,
}

impl Default for Names {
    fn default() -> Self {
        Self {
            vendor: "BareAPK".into(),
            renderer: None,
            version: NEWEST,
            release: " BareAPK".into(),
            egl_vendor: "BareAPK".into(),
            egl_version: "1.5 BareAPK".into(),
            extensions: None,
            egl_extensions: None,
            limits: HashMap::new(),
            missing: Vec::new(),
        }
    }
}

/// The number of a text such as `OpenGL ES 3.2 V@0615.0`, and what stands behind it.
fn split_version(text: &str) -> Option<(u32, &str)> {
    let (number, release) = text.strip_prefix("OpenGL ES ")?.split_at_checked(3)?;
    let known = [("3.0", 30), ("3.1", 31), ("3.2", NEWEST)];
    let (_, version) = known.into_iter().find(|(name, _)| *name == number)?;
    (release.is_empty() || release.starts_with(' ')).then_some((version, release))
}

/// Limits that say the same as another one in other units: a number, how often it counts, and what comes on top. A phone that gives only the
/// first one has the other ones too.
const FOLLOW: &[(u32, u32, i64, i64)] = &[
    (gl::MAX_VERTEX_UNIFORM_VECTORS, gl::MAX_VERTEX_UNIFORM_COMPONENTS, 4, 0),
    (gl::MAX_FRAGMENT_UNIFORM_VECTORS, gl::MAX_FRAGMENT_UNIFORM_COMPONENTS, 4, 0),
    (gl::MAX_VARYING_VECTORS, gl::MAX_VARYING_COMPONENTS, 4, 0),
    (gl::MAX_VARYING_VECTORS, gl::MAX_FRAGMENT_INPUT_COMPONENTS, 4, 0),
    (gl::MAX_VARYING_VECTORS, gl::MAX_VERTEX_OUTPUT_COMPONENTS, 4, 4),
    (gl::MAX_TEXTURE_SIZE, gl::MAX_CUBE_MAP_TEXTURE_SIZE, 1, 0),
    (gl::MAX_TEXTURE_SIZE, gl::MAX_RENDERBUFFER_SIZE, 1, 0),
    (gl::MAX_TEXTURE_SIZE, gl::MAX_VIEWPORT_DIMS, 1, 0),
    (gl::MAX_TEXTURE_SIZE, gl::MAX_FRAMEBUFFER_WIDTH, 1, 0),
    (gl::MAX_TEXTURE_SIZE, gl::MAX_FRAMEBUFFER_HEIGHT, 1, 0),
    (gl::MAX_ARRAY_TEXTURE_LAYERS, gl::MAX_FRAMEBUFFER_LAYERS, 1, 0),
];

/// The limit that somebody wants, and the number that an app sees: the wanted one, or our best.
fn checked_limit(name: &str, value: i64) -> Result<(&'static Limit, i64), Wrong> {
    let wrong = |is: String, must: String| Wrong { place: format!("limits[{name:?}]"), is, must };
    let Some(limit) = table::ALL.iter().find(|l| l.name == name) else {
        return Err(wrong(
            "unknown".into(),
            "be the name of a limit of OpenGL ES, such as GL_MAX_TEXTURE_SIZE".into(),
        ));
    };
    let (least, most) = match limit.sense {
        Sense::Most => (0, i64::MAX),
        // An offset can be below zero, and a distance cannot.
        Sense::Least if limit.best < 0 => (i64::from(i32::MIN), 0),
        Sense::Least => (1, i64::from(i32::MAX)),
    };
    if value < least {
        return Err(wrong(value.to_string(), format!("be {least} or more")));
    }
    if value > most {
        return Err(wrong(value.to_string(), format!("be {most} or less")));
    }
    let seen = match limit.sense {
        Sense::Most => value.min(limit.best),
        Sense::Least => value.max(limit.best),
    };
    Ok((limit, seen))
}

#[cfg(feature = "draw")]
fn is_of_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Extensions with a space would be two, and an empty one none.
fn check_extensions(place: &str, list: Option<&[String]>) -> Result<(), Wrong> {
    for (i, name) in list.unwrap_or_default().iter().enumerate() {
        if name.is_empty() || name.contains(char::is_whitespace) {
            let (is, must) = (format!("\"{name}\""), "be one name without a space".into());
            return Err(Wrong { place: format!("{place}[{i}]"), is, must });
        }
    }
    Ok(())
}

impl Names {
    /// The names of a phone.
    pub fn of(card: Card) -> Result<Self, Wrong> {
        let version = card.version.as_deref().unwrap_or("OpenGL ES 3.2");
        let (version, release) = split_version(version).ok_or_else(|| Wrong {
            place: "version".into(),
            is: format!("\"{version}\""),
            must: "begin with \"OpenGL ES 3.2\", \"OpenGL ES 3.1\" or \"OpenGL ES 3.0\"".into(),
        })?;
        check_extensions("extensions", card.extensions.as_deref())?;
        check_extensions("egl_extensions", card.egl_extensions.as_deref())?;
        let (mut limits, mut missing) = (HashMap::new(), Vec::new());
        for (name, value) in &card.limits {
            let (limit, seen) = checked_limit(name, *value)?;
            limits.insert(limit.word, seen);
            if seen != *value {
                missing.push(Missing { list: "limits", name: limit.name.to_owned() });
            }
        }
        for (from, to, times, more) in FOLLOW {
            if let Some(value) = limits.get(from).map(|value| value * times + more)
                && let Some(limit) = table::find(*to).filter(|limit| !limits.contains_key(&limit.word))
            {
                limits.insert(limit.word, value.min(limit.best));
            }
        }
        let mut working = |list, given: Option<Vec<String>>, can: fn(&str) -> bool| {
            let (shown, other): (Vec<_>, Vec<_>) = given?.into_iter().partition(|name| can(name));
            missing.extend(other.into_iter().map(|name| Missing { list, name }));
            Some(shown)
        };
        let extensions = working("extensions", card.extensions, known::can);
        let egl_extensions = working("egl_extensions", card.egl_extensions, known::can_egl);
        Ok(Self {
            vendor: card.vendor.unwrap_or_else(|| "Android".into()),
            renderer: Some(card.renderer.unwrap_or_else(|| "Android".into())),
            version,
            release: release.to_owned(),
            egl_vendor: card.egl_vendor.unwrap_or_else(|| "Android".into()),
            egl_version: card.egl_version.unwrap_or_else(|| "1.5 Android META-EGL".into()),
            limits,
            missing,
            extensions,
            egl_extensions: egl_extensions.map(|list| list.join(" ")),
        })
    }

    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    /// `own` is the name of the device that draws.
    pub fn renderer(&self, own: impl FnOnce() -> String) -> String {
        self.renderer.clone().unwrap_or_else(own)
    }

    /// The version as a number, such as 32.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// `GL_VERSION` of a context.
    pub fn version_text(&self, context: u32) -> String {
        if context < 20 {
            return format!("OpenGL ES-CM 1.1{}", self.release);
        }
        let v = context.min(self.version);
        format!("OpenGL ES {}.{}{}", v / 10, v % 10, self.release)
    }

    /// `GL_EXTENSIONS` of a context. All contexts from version 2.0 on have those of a phone.
    pub fn extensions(&self, context: u32) -> Vec<&str> {
        if context < 20 {
            return known::EXTENSIONS_ES1.to_vec();
        }
        if let Some(list) = &self.extensions {
            return list.iter().map(String::as_str).collect();
        }
        known::gl(context.min(self.version)).copied().collect()
    }

    /// The extensions of [`crate::glsl::rewrite`] that an app sees.
    #[cfg(feature = "draw")]
    pub(crate) fn of_text(&self) -> Vec<&'static str> {
        let Some(shown) = &self.extensions else { return Vec::new() };
        crate::glsl::rewrite::NAMES.into_iter().filter(|name| shown.iter().any(|s| s == name)).collect()
    }

    /// The list that somebody has wished for.
    pub fn given_extensions(&self) -> Option<&[String]> {
        self.extensions.as_deref()
    }

    pub fn egl_vendor(&self) -> &str {
        &self.egl_vendor
    }

    pub fn egl_version(&self) -> &str {
        &self.egl_version
    }

    pub(crate) fn given_egl_extensions(&self) -> Option<&str> {
        self.egl_extensions.as_deref()
    }

    /// `EGL_EXTENSIONS` of a display.
    pub fn egl_extensions(&self) -> &str {
        self.egl_extensions.as_deref().unwrap_or(known::EGL)
    }

    /// What the phone has and an app does not see, because we cannot do it.
    pub fn not_supported(&self) -> &[Missing] {
        &self.missing
    }

    /// The text of a shader with the limits of a phone in the place of names such as `gl_MaxVertexAttribs`.
    #[cfg(feature = "draw")]
    pub(crate) fn with_limits<'a>(&self, text: &'a str) -> Cow<'a, str> {
        const START: &str = "gl_Max";
        if self.limits.is_empty() || !text.contains(START) {
            return Cow::Borrowed(text);
        }
        let (mut out, mut rest) = (String::with_capacity(text.len()), text);
        while let Some(at) = rest.find(START) {
            let is_start = !rest[..at].ends_with(is_of_name);
            let end = rest[at..].find(|c| !is_of_name(c)).map_or(rest.len(), |len| at + len);
            out += &rest[..at];
            match self.constant(&rest[at..end]).filter(|_| is_start) {
                Some(number) => out += &number,
                None => out += &rest[at..end],
            }
            rest = &rest[end..];
        }
        Cow::Owned(out + rest)
    }

    /// The value of a constant of GLSL, if a phone has another one than we.
    #[cfg(feature = "draw")]
    fn constant(&self, name: &str) -> Option<String> {
        // In old shaders this one says what an extension allows.
        if name == "gl_MaxDrawBuffers" {
            return None;
        }
        // A vector has four components.
        let (name, share) = match name {
            "gl_MaxVertexOutputVectors" => ("gl_MaxVertexOutputComponents", 4),
            "gl_MaxFragmentInputVectors" => ("gl_MaxFragmentInputComponents", 4),
            "gl_MaxAtomicCounterBindings" => ("gl_MaxAtomicCounterBufferBindings", 1),
            _ => (name, 1),
        };
        let mut word = String::from("GL");
        for c in name.strip_prefix("gl_")?.chars() {
            if c.is_ascii_uppercase() {
                word.push('_');
            }
            word.push(c.to_ascii_uppercase());
        }
        let limit = table::ALL.iter().find(|limit| limit.name == word)?;
        let value = *self.limits.get(&limit.word)?;
        Some(match limit.form {
            table::Form::Each(most) => {
                let [x, y, z] = most.map(|most| value.min(most));
                format!("ivec3({x}, {y}, {z})")
            }
            _ => (value / share).to_string(),
        })
    }

    /// All limits with their names.
    pub fn limits(&self) -> impl Iterator<Item = (&'static str, i64)> {
        table::ALL.iter().map(|limit| (limit.name, self.limit(limit)))
    }

    pub(crate) fn limit(&self, limit: &Limit) -> i64 {
        self.limits.get(&limit.word).copied().unwrap_or(limit.value)
    }

    /// The same by its word. It is one of the table.
    #[cfg(any(test, feature = "draw"))]
    pub(crate) fn limit_of(&self, word: u32) -> i64 {
        table::find(word).map_or(0, |limit| self.limit(limit))
    }

    /// The version in the form of `ro.opengles.version` and `reqGlEsVersion`.
    pub fn packed_version(&self) -> u32 {
        ((self.version / 10) << 16) | (self.version % 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone() -> Card {
        Card {
            vendor: Some("ARM".into()),
            renderer: Some("Mali-G715".into()),
            version: Some("OpenGL ES 3.1 v1.r44p0".into()),
            extensions: Some(vec!["GL_KHR_debug".into(), "GL_ARM_mali_shader_binary".into()]),
            egl_extensions: Some(vec!["EGL_KHR_image".into(), "EGL_ARM_implicit_external_sync".into()]),
            limits: vec![("GL_MAX_TEXTURE_SIZE".into(), 16384)],
            ..Card::default()
        }
    }

    #[test]
    fn a_phone_has_its_own_names() {
        let names = Names::of(phone()).unwrap();
        assert_eq!((names.vendor(), names.renderer(String::new)), ("ARM", "Mali-G715".into()));
        let versions = [11, 30, 32].map(|context| names.version_text(context));
        assert_eq!(
            versions,
            ["OpenGL ES-CM 1.1 v1.r44p0", "OpenGL ES 3.0 v1.r44p0", "OpenGL ES 3.1 v1.r44p0"]
        );
        assert_eq!(names.extensions(32), ["GL_KHR_debug"]);
        assert_eq!(names.egl_extensions(), "EGL_KHR_image");
        let missing = |list, name: &str| Missing { list, name: name.to_owned() };
        let all = [
            missing("extensions", "GL_ARM_mali_shader_binary"),
            missing("egl_extensions", "EGL_ARM_implicit_external_sync"),
        ];
        assert_eq!(names.not_supported(), all);
        assert_eq!((names.limit_of(gl::MAX_TEXTURE_SIZE), names.limit_of(gl::MAX_SAMPLES)), (16384, 4));
        assert_eq!(names.packed_version(), 0x3_0001);
    }

    #[test]
    fn a_phone_without_details_does_not_name_us() {
        let names = Names::of(Card::default()).unwrap();
        let texts = [
            names.vendor().to_owned(),
            names.renderer(|| "BareAPK (a card)".into()),
            names.version_text(32),
            names.version_text(11),
            names.egl_vendor().to_owned(),
            names.egl_version().to_owned(),
            names.extensions(32).join(" "),
        ];
        assert!(!texts.concat().contains("BareAPK"), "{texts:?}");
        assert_eq!(names.not_supported(), []);
        assert_eq!(Names::default().version_text(32), "OpenGL ES 3.2 BareAPK");
    }

    #[test]
    fn a_wrong_value_has_its_place_in_the_error() {
        let wrong = |change: fn(&mut Card)| {
            let mut card = phone();
            change(&mut card);
            Names::of(card).unwrap_err().to_string()
        };
        assert_eq!(
            wrong(|c| c.limits = vec![("GL_MAX_TEXTURE_SIZE".into(), -1)]),
            "limits[\"GL_MAX_TEXTURE_SIZE\"] is -1. It must be 0 or more."
        );
        assert_eq!(
            wrong(|c| c.limits = vec![("GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT".into(), 0)]),
            "limits[\"GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT\"] is 0. It must be 1 or more."
        );
        assert!(
            wrong(|c| c.limits = vec![("GL_MAX_WISHES".into(), 3)])
                .starts_with("limits[\"GL_MAX_WISHES\"] is unknown.")
        );
        assert!(
            wrong(|c| c.version = Some("OpenGL ES 3.20".into()))
                .starts_with("version is \"OpenGL ES 3.20\".")
        );
        assert!(wrong(|c| c.extensions = Some(vec!["GL_A GL_B".into()])).starts_with("extensions[0] is"));
    }

    #[test]
    fn a_limit_beyond_ours_is_our_best() {
        let limits = [
            ("GL_MAX_TEXTURE_SIZE", 65536),
            ("GL_MAX_UNIFORM_BLOCK_SIZE", 1 << 40),
            ("GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT", 1),
            ("GL_MAX_SAMPLES", 1),
            ("GL_MIN_PROGRAM_TEXEL_OFFSET", -8),
        ];
        let limits = limits.map(|(name, value)| (name.to_owned(), value)).to_vec();
        let names = Names::of(Card { limits, ..Card::default() }).unwrap();
        let seen = names.limits().collect::<HashMap<_, _>>();
        for limit in table::ALL.iter().filter(|limit| names.missing.iter().any(|m| m.name == limit.name)) {
            assert_eq!(seen[limit.name], limit.best, "{}", limit.name);
        }
        assert_eq!(seen["GL_MAX_SAMPLES"], 1);
        let missing = names.not_supported();
        assert!(missing.iter().all(|m| m.list == "limits"));
        assert_eq!(
            missing.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["GL_MAX_TEXTURE_SIZE", "GL_MAX_UNIFORM_BLOCK_SIZE", "GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT"]
        );
    }

    #[test]
    fn the_same_limit_in_other_units_follows() {
        let limits =
            [("GL_MAX_VARYING_VECTORS", 31), ("GL_MAX_TEXTURE_SIZE", 16383), ("GL_MAX_FRAMEBUFFER_WIDTH", 5)];
        let limits = limits.map(|(name, value)| (name.to_owned(), value)).to_vec();
        let names = Names::of(Card { limits, ..Card::default() }).unwrap();
        let seen = [gl::MAX_VARYING_COMPONENTS, gl::MAX_VERTEX_OUTPUT_COMPONENTS, gl::MAX_VIEWPORT_DIMS];
        assert_eq!(seen.map(|word| names.limit_of(word)), [112, 116, 16383]);
        assert_eq!(names.limit_of(gl::MAX_FRAMEBUFFER_WIDTH), 5);
    }

    #[cfg(feature = "draw")]
    #[test]
    fn a_shader_sees_the_limits_of_the_phone() {
        let limits = [("GL_MAX_VERTEX_UNIFORM_VECTORS", 256), ("GL_MAX_COMPUTE_WORK_GROUP_SIZE", 100)];
        let limits = limits.map(|(name, value)| (name.to_owned(), value)).to_vec();
        let names = Names::of(Card { limits, ..Card::default() }).unwrap();
        let text = "vec4 a[gl_MaxVertexUniformVectors]; int my_gl_MaxVertexUniformVectors = gl_MaxVertexAttribs, b = gl_MaxComputeWorkGroupSize.z;";
        assert_eq!(
            names.with_limits(text),
            "vec4 a[256]; int my_gl_MaxVertexUniformVectors = gl_MaxVertexAttribs, b = ivec3(100, 100, 64).z;"
        );
        assert_eq!(Names::default().with_limits(text), text);
    }

    #[test]
    fn each_limit_is_there_once() {
        for (i, limit) in table::ALL.iter().enumerate() {
            assert!(
                table::ALL[..i].iter().all(|l| l.word != limit.word && l.name != limit.name),
                "{}",
                limit.name
            );
            let is_better = if limit.sense == Sense::Most {
                limit.best >= limit.value
            } else {
                limit.best <= limit.value
            };
            assert!(is_better, "{}", limit.name);
        }
    }
}
