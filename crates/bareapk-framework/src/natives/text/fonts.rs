//! `android.graphics.fonts`: single fonts and families of them.

use std::sync::Arc;

use bareapk_gfx::text::{Face, FontEntry, FontFamily, FontSource, FontStyle, LocaleList, Variant, Variation};
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::{PaintPeer, metrics, shared};

/// A font with what the Java side asks about it.
pub(crate) struct Font {
    entry: Arc<FontEntry>,
    locales: Option<Arc<LocaleList>>,
    /// The file as the device names it. Fonts from memory have none.
    path: Option<String>,
    index: u32,
    axes: Vec<Variation>,
}

/// The Rust side of a `Font`.
pub(crate) struct FontPeer(pub Arc<Font>);

/// The Rust side of a `FontFamily`.
pub(crate) struct FamilyPeer {
    pub family: Arc<FontFamily>,
    fonts: Vec<Arc<Font>>,
    locales: Option<Arc<LocaleList>>,
}

impl FamilyPeer {
    /// A family of which the Java side asks nothing.
    pub fn of_family(family: Arc<FontFamily>) -> Self {
        Self { family, fonts: Vec::new(), locales: None }
    }
}

impl Font {
    /// A font that a layout has chosen.
    pub fn of_face(env: &Env, face: &Arc<Face>) -> Arc<Self> {
        let (weight, italic) = face.style();
        let path = face.source().path.as_deref().map(|path| shared(env).device_path(path));
        Arc::new(Self {
            entry: Arc::new(FontEntry::new(face.clone(), FontStyle { weight, italic })),
            locales: None,
            path,
            index: face.index(),
            axes: face.variations().to_vec(),
        })
    }

    pub fn face(&self, env: &Env) -> Result<&Arc<Face>, Thrown> {
        self.entry.face().ok_or_else(|| {
            let path = self.path.as_deref().unwrap_or("in memory");
            env.throw_argument(&format!(
                "Failed to create internal object. maybe invalid font data. filePath {path}"
            ))
        })
    }

    fn bytes(&self, env: &Env) -> Result<&[u8], Thrown> {
        Ok(self.face(env)?.source().bytes())
    }
}

/// The memory of a direct `ByteBuffer`, which lives as long as this value.
pub(super) struct Buffer {
    at: usize,
    len: usize,
    _object: Global,
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: the buffer is kept alive, and the platform asks apps not to change it while a font uses it.
        unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len) }
    }
}

pub(super) fn buffer(env: &Env, object: Ref) -> Result<Buffer, Thrown> {
    if object.is_null() {
        return Err(env.throw_null("buffer"));
    }
    let (at, len) = (env.field::<i64>(object, "address")?, env.field::<i32>(object, "capacity")?);
    if at == 0 {
        return Err(env.throw_argument("Not a direct buffer"));
    }
    if len <= 0 {
        return Err(env.throw_argument("buffer size must not be zero or negative"));
    }
    Ok(Buffer { at: at as usize, len: len as usize, _object: env.global(object) })
}

type Axes = Mutex<Vec<Variation>>;

fn font_style(weight: i32, italic: bool) -> FontStyle {
    FontStyle { weight: weight.clamp(1, 1000) as u16, italic }
}

fn tags(list: Option<String>) -> Option<Arc<LocaleList>> {
    list.filter(|t| !t.is_empty()).map(|t| LocaleList::new(&t))
}

#[allow(clippy::too_many_arguments)] // The native method has them.
fn build(
    env: &Env,
    builder: Peer<Axes>,
    data: Ref,
    path: Option<String>,
    languages: Option<String>,
    weight: i32,
    italic: bool,
    index: i32,
) -> Result<Peer<FontPeer>, Thrown> {
    let axes = std::mem::take(&mut *builder.lock());
    builder.free();
    let index = index.max(0) as u32;
    let style = font_style(weight, italic);
    let path = path.filter(|p| !p.is_empty());
    // Files of the platform are sound, and most of them are never used. They are opened when a text needs them.
    let own = path.as_deref().and_then(|p| shared(env).font_file(p));
    let entry = match own {
        Some(file) => FontEntry::file(file, index, axes.clone(), style),
        None => {
            let mut source = FontSource::from_bytes(buffer(env, data)?);
            source.path = path.as_deref().map(Into::into);
            let face = Face::new(&source, index, &axes).ok_or_else(|| {
                let path = path.as_deref().unwrap_or_default();
                let text = "Failed to create internal object. maybe invalid font data. filePath ";
                env.throw_argument(&format!("{text}{path}"))
            })?;
            FontEntry::new(face, style)
        }
    };
    let font = Font { entry: Arc::new(entry), locales: tags(languages), path, index, axes };
    Ok(Peer::new(env, FontPeer(Arc::new(font))))
}

/// The same file with other axes, weight or number in the collection.
fn change(
    env: &Env,
    from: Peer<FontPeer>,
    builder: Peer<Axes>,
    weight: i32,
    italic: bool,
    index: i32,
) -> Result<Peer<FontPeer>, Thrown> {
    let axes = std::mem::take(&mut *builder.lock());
    builder.free();
    let index = index.max(0) as u32;
    let old = &from.0;
    let face = Face::new(old.face(env)?.source(), index, &axes);
    let face = face.ok_or_else(|| env.throw_argument("the file has no font with this number"))?;
    let entry = Arc::new(FontEntry::new(face, font_style(weight, italic)));
    let font = Font { entry, locales: None, path: old.path.clone(), index, axes };
    Ok(Peer::new(env, FontPeer(Arc::new(font))))
}

fn glyph_bounds(
    env: &Env,
    font: Peer<FontPeer>,
    glyph: i32,
    paint: Peer<PaintPeer>,
    out: Ref,
) -> Result<f32, Thrown> {
    let (size, scale_x, skew_x, bold, linear) = paint.0.lock().font_style();
    let face = font.0.face(env)?.clone();
    let scaled = bareapk_gfx::text::Scaled { face, size, scale_x, skew_x, bold, linear };
    let glyph = glyph as u32 & 0xffff;
    if !out.is_null() {
        let r = scaled.bounds(glyph);
        let all = [("left", r.left), ("top", r.top), ("right", r.right), ("bottom", r.bottom)];
        all.into_iter().try_for_each(|(name, value)| env.set_field(out, name, value))?;
    }
    Ok(scaled.advance(glyph))
}

fn font_metrics(env: &Env, font: Peer<FontPeer>, paint: Peer<PaintPeer>, out: Ref) -> Result<f32, Thrown> {
    let (size, scale_x, skew_x, bold, linear) = paint.0.lock().font_style();
    let face = font.0.face(env)?.clone();
    metrics::fill(
        env,
        &bareapk_gfx::text::Scaled { face, size, scale_x, skew_x, bold, linear }.metrics(),
        out,
    )
}

fn build_family(
    env: &Env,
    builder: Peer<Mutex<Vec<Arc<Font>>>>,
    languages: Option<String>,
    variant: i32,
    custom: bool,
    named: bool,
) -> Result<Peer<FamilyPeer>, Thrown> {
    let fonts = std::mem::take(&mut *builder.lock());
    builder.free();
    let locales = tags(languages);
    let variant = match variant {
        1 => Variant::Compact,
        2 => Variant::Elegant,
        _ => Variant::Default,
    };
    let entries = fonts.iter().map(|f| f.entry.clone()).collect();
    let known = locales.clone().unwrap_or_else(|| LocaleList::new(""));
    let family = FontFamily::new(entries, known, variant, custom, named);
    let family = family.ok_or_else(|| env.throw_argument("a font family needs a font"))?;
    Ok(Peer::new(env, FamilyPeer { family, fonts, locales }))
}

/// A table of a font file.
fn table<'a>(file: &'a [u8], index: usize, name: &[u8; 4]) -> Option<&'a [u8]> {
    let u32_at = |at: usize| Some(u32::from_be_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
    let start = if file.starts_with(b"ttcf") { u32_at(12 + index * 4)? } else { 0 };
    let count = usize::from(u16::from_be_bytes(file.get(start + 4..start + 6)?.try_into().ok()?));
    let entry = (0..count).map(|n| start + 12 + n * 16).find(|at| file.get(*at..at + 4) == Some(name))?;
    let (offset, len) = (u32_at(entry + 8)?, u32_at(entry + 12)?);
    file.get(offset..offset.checked_add(len)?)
}

fn revision(env: &Env, data: Ref, index: i32) -> Result<i64, Thrown> {
    let data = buffer(env, data)?;
    let head = table(data.as_ref(), index.max(0) as usize, b"head");
    let bytes = head.and_then(|t| t.get(4..8)?.try_into().ok());
    Ok(bytes.map_or(-1, |b| u32::from_be_bytes(b).into()))
}

fn post_script_name(env: &Env, data: Ref, index: i32) -> Result<Option<String>, Thrown> {
    let source = FontSource::from_bytes(buffer(env, data)?);
    Ok(Face::new(&source, index.max(0) as u32, &[]).and_then(|f| f.name(6)))
}

/// 1 for outlines in the PostScript format, 0 for others.
fn is_post_script(env: &Env, data: Ref, index: i32) -> Result<i32, Thrown> {
    let data = buffer(env, data)?;
    let has = |name| table(data.as_ref(), index.max(0) as usize, name).is_some();
    Ok(i32::from(has(b"CFF ") || has(b"CFF2")))
}

/// `SystemFonts.getAvailableFonts`: the numbers of all fonts of the platform.
fn available(env: &Env) -> Result<Ref, Thrown> {
    let shared = shared(env);
    let families = env.blocking(|| shared.all_fonts().map(|f| f.families()).unwrap_or_default());
    let mut numbers = Vec::new();
    for family in families {
        let locales = (!family.locales().tags().is_empty()).then(|| family.locales().clone());
        for entry in family.fonts() {
            let Some((path, index, axes)) = entry.place() else { continue };
            let font = Font {
                entry: entry.clone(),
                locales: locales.clone(),
                path: Some(shared.device_path(&path.to_string_lossy())),
                index,
                axes: axes.to_vec(),
            };
            numbers.push(Peer::new(env, FontPeer(Arc::new(font))).raw());
        }
    }
    env.new_array_from(&numbers)
}

pub(super) fn register(reg: &mut Registry) {
    type F = Peer<FontPeer>;
    type M = Peer<FamilyPeer>;
    type B = Peer<Mutex<Vec<Arc<Font>>>>;
    reg.class("android/graphics/fonts/Font$Builder")
        .method("nInitBuilder", "()J", |env: &Env| Peer::new(env, Axes::default()))
        .method("nAddAxis", "(JIF)V", |_: &Env, builder: Peer<Axes>, tag: i32, value: f32| {
            builder.lock().push(Variation { tag: tag.to_be_bytes(), value });
        })
        .method("nBuild", "(JLjava/nio/ByteBuffer;Ljava/lang/String;Ljava/lang/String;IZI)J", build)
        .method("nClone", "(JJIZI)J", change);
    reg.class("android/graphics/fonts/Font")
        .method("nGetReleaseNativeFont", "()J", |env: &Env| F::finalizer(env))
        .method("nGetAvailableFontSet", "()[J", available)
        // Families keep the font itself, so a second number for it needs nothing more.
        .method("nGetMinikinFontPtr", "(J)J", |_: &Env, f: F| Arc::as_ptr(&f.0.entry) as i64)
        .method("nCloneFont", "(J)J", |env: &Env, f: F| Peer::new(env, FontPeer(f.0.clone())))
        .method("nGetPackedStyle", "(J)I", |_: &Env, f: F| {
            let style = f.0.entry.style;
            i32::from(style.italic) << 16 | i32::from(style.weight)
        })
        .method("nGetFontPath", "(J)Ljava/lang/String;", |_: &Env, f: F| f.0.path.clone())
        .method("nGetIndex", "(J)I", |_: &Env, f: F| f.0.index as i32)
        .method("nGetLocaleList", "(J)Ljava/lang/String;", |_: &Env, f: F| {
            f.0.locales.as_ref().map(|l| l.tags())
        })
        .method("nGetAxisCount", "(J)I", |_: &Env, f: F| f.0.axes.len() as i32)
        .method("nGetAxisInfo", "(JI)J", |env: &Env, f: F, index: i32| {
            let axis = f.0.axes.get(index as usize).ok_or_else(|| super::out_of_bounds(env))?;
            Ok::<i64, Thrown>(i64::from(i32::from_be_bytes(axis.tag)) << 32 | i64::from(axis.value.to_bits()))
        })
        .method("nGetBufferAddress", "(J)J", |env: &Env, f: F| {
            Ok::<_, Thrown>(f.0.bytes(env)?.as_ptr() as i64)
        })
        // Fonts from one place in memory are one source.
        .method("nGetSourceId", "(J)I", |env: &Env, f: F| {
            Ok::<_, Thrown>((f.0.bytes(env)?.as_ptr() as usize >> 4) as i32)
        })
        .method("nNewByteBuffer", "(J)Ljava/nio/ByteBuffer;", |env: &Env, f: F| {
            let bytes = f.0.bytes(env)?;
            env.new_object("java/nio/DirectByteBuffer", "(JI)V", (bytes.as_ptr() as i64, bytes.len() as i32))
        })
        .method("nGetGlyphBounds", "(JIJLandroid/graphics/RectF;)F", glyph_bounds)
        .method("nGetFontMetrics", "(JJLandroid/graphics/Paint$FontMetrics;)F", font_metrics);
    reg.class("android/graphics/fonts/FontFamily$Builder")
        .method("nInitBuilder", "()J", |env: &Env| Peer::new(env, Mutex::new(Vec::<Arc<Font>>::new())))
        .method("nAddFont", "(JJ)V", |_: &Env, builder: B, font: F| builder.lock().push(font.0.clone()))
        .method("nBuild", "(JLjava/lang/String;IZZ)J", build_family)
        .method("nGetReleaseNativeFamily", "()J", |env: &Env| M::finalizer(env));
    reg.class("android/graphics/fonts/FontFamily")
        .method("nGetFontSize", "(J)I", |_: &Env, family: M| family.fonts.len() as i32)
        .method("nGetFont", "(JI)J", |env: &Env, family: M, index: i32| {
            let font = family.fonts.get(index as usize).ok_or_else(|| super::out_of_bounds(env))?;
            Ok::<_, Thrown>(Peer::new(env, FontPeer(font.clone())))
        })
        .method("nGetLangTags", "(J)Ljava/lang/String;", |_: &Env, family: M| {
            family.locales.as_ref().map(|l| l.tags())
        })
        .method("nGetVariant", "(J)I", |_: &Env, family: M| family.family.variant() as i32);
    reg.class("android/graphics/fonts/FontFileUtil")
        .method("nGetFontRevision", "(Ljava/nio/ByteBuffer;I)J", revision)
        .method("nGetFontPostScriptName", "(Ljava/nio/ByteBuffer;I)Ljava/lang/String;", post_script_name)
        .method("nIsPostScriptType1Font", "(Ljava/nio/ByteBuffer;I)I", is_post_script);
}

#[cfg(test)]
mod tests {
    use super::table;

    #[test]
    fn finds_tables() {
        let mut file = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        file.extend(b"head\0\0\0\0\0\0\0\x1c\0\0\0\x02hi");
        assert_eq!(table(&file, 0, b"head"), Some(&b"hi"[..]));
        assert_eq!(table(&file, 0, b"name"), None);
        assert_eq!(table(&file[..20], 0, b"head"), None);
        assert_eq!(table(b"ttcf", 7, b"head"), None);
    }
}
