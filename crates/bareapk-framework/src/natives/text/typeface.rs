//! `android.graphics.Typeface`: families with a style.

use std::collections::BTreeSet;
use std::sync::Arc;

use bareapk_gfx::text::{FontCollection, FontStyle, Typeface, Variation};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::fonts::FamilyPeer;
use super::shared;
use crate::java;
use crate::raw::nothing;

/// Bits of `Typeface.getStyle`.
const BOLD: i32 = 1;
const ITALIC: i32 = 2;
/// `Typeface.RESOLVE_BY_FONT_TABLE`.
const BY_FONT: i32 = -1;
const NORMAL_WEIGHT: i32 = 400;
/// From this weight on, a font counts as bold.
const BOLD_FROM: i32 = 600;

/// The Rust side of a `Typeface`.
pub(crate) struct TypefacePeer {
    face: Arc<Typeface>,
    /// What the app asked for, or what the weight stands for.
    style: i32,
}

impl TypefacePeer {
    pub fn typeface(&self) -> Arc<Typeface> {
        self.face.clone()
    }
}

type T = Peer<TypefacePeer>;

fn style_of(weight: i32, italic: bool) -> i32 {
    (if weight >= BOLD_FROM { BOLD } else { 0 }) | (if italic { ITALIC } else { 0 })
}

/// The typeface behind a number, or the default one for 0.
fn resolve(env: &Env, from: Option<T>) -> Result<(Arc<Typeface>, i32), Thrown> {
    if let Some(from) = from {
        return Ok((from.face.clone(), from.style));
    }
    let face = shared(env).default_typeface();
    let face = face.ok_or_else(|| env.throw_state("the platform image has no fonts"))?;
    let style = style_of(face.style.weight.into(), face.style.italic);
    Ok((face, style))
}

fn relative(env: &Env, from: Option<T>, style: i32) -> Result<T, Thrown> {
    let (face, _) = resolve(env, from)?;
    let face = Arc::new(face.relative(style & BOLD != 0, style & ITALIC != 0));
    Ok(Peer::new(env, TypefacePeer { face, style }))
}

fn exact(env: &Env, from: Option<T>, weight: i32, italic: bool) -> Result<T, Thrown> {
    let (face, _) = resolve(env, from)?;
    let face = Arc::new(face.absolute(weight.clamp(1, 1000) as u16, italic));
    Ok(Peer::new(env, TypefacePeer { face, style: style_of(weight, italic) }))
}

fn with_axes(env: &Env, from: Option<T>, axes: Ref) -> Result<T, Thrown> {
    let (face, style) = resolve(env, from)?;
    let mut variations = Vec::new();
    java::for_each(env, axes, |axis| {
        if !axis.is_null() {
            let tag: i32 = env.call(axis, "getOpenTypeTagValue", "()I", ())?;
            let value = env.call(axis, "getStyleValue", "()F", ())?;
            variations.push(Variation { tag: tag.to_be_bytes(), value });
        }
        Ok(())
    })?;
    // Fonts without any of these axes stay as they are.
    let fonts = face.fonts.with_variations(&variations).unwrap_or_else(|| face.fonts.clone());
    Ok(Peer::new(env, TypefacePeer { face: Arc::new(Typeface { fonts, ..(*face).clone() }), style }))
}

/// The same fonts, with another weight in the place of the normal one.
fn with_weight(env: &Env, from: Option<T>, weight: i32) -> Result<T, Thrown> {
    let (face, style) = resolve(env, from)?;
    let face = Typeface { base_weight: weight.clamp(1, 1000) as u16, ..(*face).clone() };
    let face = Arc::new(face.relative(style & BOLD != 0, style & ITALIC != 0));
    Ok(Peer::new(env, TypefacePeer { face, style }))
}

fn of_families(env: &Env, families: Ref, fallback: Option<T>, weight: i32, italic: i32) -> Result<T, Thrown> {
    let mut all = Vec::new();
    for raw in env.read_array::<i64>(families)? {
        let family = Peer::<FamilyPeer>::from_raw(env, raw);
        all.push(family.ok_or_else(|| env.throw_state("a font family was freed"))?.family.clone());
    }
    // The first font of the first family says how heavy the typeface is, when nobody else does.
    let first = all.first().and_then(|f| f.closest(FontStyle::default())).map(|f| f.face.style());
    if let Some(fallback) = &fallback {
        all.extend(fallback.face.fonts.families().iter().cloned());
    }
    let fonts = FontCollection::new(all, Some(shared(env).host_fonts()));
    let fonts = fonts.ok_or_else(|| env.throw_argument("a typeface needs a font family"))?;
    let weight = match weight {
        BY_FONT => first.map_or(NORMAL_WEIGHT, |(weight, _)| weight.into()),
        ..0 => NORMAL_WEIGHT,
        known => known,
    };
    let italic = if italic == BY_FONT { first.is_some_and(|(_, italic)| italic) } else { italic != 0 };
    let style = FontStyle { weight: weight.clamp(1, 1000) as u16, italic };
    let face = Arc::new(Typeface::new(fonts, style));
    Ok(Peer::new(env, TypefacePeer { face, style: style_of(weight, italic) }))
}

/// The axes that any font of a typeface has, or null.
fn axes(env: &Env, from: T) -> Result<Ref, Thrown> {
    let families = from.face.fonts.families();
    let axes = families.iter().flat_map(|f| f.fonts()).flat_map(|f| f.axes());
    let tags: BTreeSet<i32> = axes.map(|a| i32::from_be_bytes(a.tag)).collect();
    if tags.is_empty() {
        return Ok(Ref::NULL);
    }
    env.new_array_from(&tags.into_iter().collect::<Vec<_>>())
}

/// `SharedMemory` with the names of the platform's typefaces, in the form of `Typeface.serializeFontMap`: the size of the
/// typefaces, then each name after its size. The system of a phone makes it once for all apps. The typefaces themselves are not
/// in it, because [`read`] gives them in the same order. Null when the platform has no fonts.
pub(crate) fn system_map(env: &Env) -> Result<Ref, Thrown> {
    let Some(fonts) = env.blocking(|| shared(env).all_fonts()) else { return Ok(Ref::NULL) };
    let mut bytes = 0i32.to_be_bytes().to_vec();
    for name in fonts.names() {
        bytes.extend((name.len() as i32).to_be_bytes());
        bytes.extend(name.as_bytes());
    }
    let bytes: Vec<i8> = bytes.into_iter().map(|b| b as i8).collect();
    const CLASS: &str = "android/os/SharedMemory";
    let types = "(Ljava/lang/String;I)Landroid/os/SharedMemory;";
    let memory: Ref =
        env.call_static(CLASS, "create", types, (env.new_string("fontMap")?, bytes.len() as i32))?;
    let buffer: Ref = env.call(memory, "mapReadWrite", "()Ljava/nio/ByteBuffer;", ())?;
    env.call::<Ref>(buffer, "put", "([B)Ljava/nio/ByteBuffer;", (env.new_array_from(&bytes)?,))?;
    env.call_static::<()>(CLASS, "unmap", "(Ljava/nio/ByteBuffer;)V", (buffer,))?;
    Ok(memory)
}

/// The typefaces that belong to the names of [`system_map`], or null.
fn read(env: &Env, _names: Ref, _at: i32) -> Result<Ref, Thrown> {
    let Some(fonts) = env.blocking(|| shared(env).all_fonts()) else { return Ok(Ref::NULL) };
    let number = |(_, face, family): (&str, &Typeface, FontStyle)| {
        let style = style_of(family.weight.into(), family.italic);
        Peer::new(env, TypefacePeer { face: Arc::new(face.clone()), style }).raw()
    };
    env.new_array_from(&fonts.typefaces().map(number).collect::<Vec<i64>>())
}

pub(super) fn register(reg: &mut Registry) {
    const CLASS: &str = "android/graphics/Typeface";
    reg.class(CLASS)
        .method("nativeCreateFromTypeface", "(JI)J", relative)
        .method("nativeCreateFromTypefaceWithExactStyle", "(JIZ)J", exact)
        .method("nativeCreateFromTypefaceWithVariation", "(JLjava/util/List;)J", with_axes)
        .method("nativeCreateWeightAlias", "(JI)J", with_weight)
        .method("nativeCreateFromArray", "([JJII)J", of_families)
        .method("nativeReadTypefaces", "(Ljava/nio/ByteBuffer;I)[J", read)
        .method("nativeGetReleaseFunc", "()J", |env: &Env| T::finalizer(env))
        .method("nativeGetStyle", "(J)I", |_: &Env, face: T| face.style)
        .method("nativeGetWeight", "(J)I", |_: &Env, face: T| i32::from(face.face.style.weight))
        .method("nativeGetSupportedAxes", "(J)[I", axes)
        .method("nativeSetDefault", "(J)V", |env: &Env, face: T| {
            *shared(env).default.write() = Some(face.typeface());
        })
        .method(
            "nativeForceSetStaticFinalField",
            "(Ljava/lang/String;Landroid/graphics/Typeface;)V",
            |env: &Env, name: String, face: Ref| env.set_static_field(CLASS, &name, face),
        );
    // Fonts are opened when text needs them, and the lists of the platform are read from its image.
    nothing(
        reg,
        CLASS,
        &[
            ("nativeWarmUpCache", "(Ljava/lang/String;)V"),
            ("nativeAddFontCollections", "(J)V"),
            ("nativeRegisterGenericFamily", "(Ljava/lang/String;J)V"),
            ("nativeRegisterLocaleList", "(Ljava/lang/String;)V"),
        ],
    );
}
