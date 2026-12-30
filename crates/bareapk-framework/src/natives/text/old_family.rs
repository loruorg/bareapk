//! `android.graphics.FontFamily`: the older class for fonts of an app, which support libraries still use.

use std::sync::Arc;

use bareapk_gfx::text::{Face, FontEntry, FontFamily, FontSource, FontStyle, LocaleList, Variant, Variation};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::fonts::{FamilyPeer, buffer};

/// `Typeface.RESOLVE_BY_FONT_TABLE`.
const BY_FONT: i32 = -1;

struct State {
    locales: Arc<LocaleList>,
    variant: Variant,
    fonts: Vec<Arc<FontEntry>>,
    /// For the next font.
    axes: Vec<Variation>,
}

type Builder = Mutex<State>;

fn new_builder(env: &Env, languages: Option<String>, variant: i32) -> Peer<Builder> {
    let variant = match variant {
        1 => Variant::Compact,
        2 => Variant::Elegant,
        _ => Variant::Default,
    };
    let locales = LocaleList::new(&languages.unwrap_or_default());
    Peer::new(env, Mutex::new(State { locales, variant, fonts: Vec::new(), axes: Vec::new() }))
}

/// Adds a font from memory. False if the bytes are no font.
fn add(
    env: &Env,
    builder: Peer<Builder>,
    data: Ref,
    index: i32,
    weight: i32,
    italic: i32,
) -> Result<bool, Thrown> {
    let source = FontSource::from_bytes(buffer(env, data)?);
    let mut state = builder.lock();
    let axes = std::mem::take(&mut state.axes);
    let Some(face) = Face::new(&source, index.max(0) as u32, &axes) else { return Ok(false) };
    let (own_weight, own_italic) = face.style();
    let style = FontStyle {
        weight: if weight == BY_FONT { own_weight } else { weight.clamp(1, 1000) as u16 },
        italic: if italic == BY_FONT { own_italic } else { italic != 0 },
    };
    state.fonts.push(Arc::new(FontEntry::new(face, style)));
    Ok(true)
}

/// Gives no family, which is 0, when there is no font.
fn create(env: &Env, builder: Peer<Builder>) -> Option<Peer<FamilyPeer>> {
    let mut state = builder.lock();
    let fonts = std::mem::take(&mut state.fonts);
    let family = FontFamily::new(fonts, state.locales.clone(), state.variant, true, false)?;
    Some(Peer::new(env, FamilyPeer::of_family(family)))
}

pub(super) fn register(reg: &mut Registry) {
    type B = Peer<Builder>;
    reg.class("android/graphics/FontFamily")
        .method("nInitBuilder", "(Ljava/lang/String;I)J", new_builder)
        .method("nAddAxisValue", "(JIF)V", |_: &Env, builder: B, tag: i32, value: f32| {
            builder.lock().axes.push(Variation { tag: tag.to_be_bytes(), value });
        })
        .method("nAddFont", "(JLjava/nio/ByteBuffer;III)Z", add)
        .method("nAddFontWeightStyle", "(JLjava/nio/ByteBuffer;III)Z", add)
        .method("nCreateFamily", "(J)J", |env: &Env, builder: B| create(env, builder).map_or(0, |f| f.raw()))
        .method("nGetBuilderReleaseFunc", "()J", |env: &Env| B::finalizer(env))
        .method("nGetFamilyReleaseFunc", "()J", |env: &Env| Peer::<FamilyPeer>::finalizer(env));
}
