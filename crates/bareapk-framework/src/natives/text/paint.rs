//! `android.graphics.Paint`: its state. What it measures is in `measure.rs` and `metrics.rs`.

use std::sync::Arc;

use bareapk_gfx::canvas::{Blender, Paint, ShadowLayer, Style};
use bareapk_gfx::color::Color;
use bareapk_gfx::path::{Cap, Join};
use bareapk_gfx::raster::{BlendMode, f16_to_f32};
use bareapk_gfx::text::{EndEdit, LocaleList, StartEdit, TextStyle, Typeface, Variant};
use bareapk_vm::{Env, Peer, Registry};
use parking_lot::Mutex;

use super::{Shared, TypefacePeer, shared};

/// Bits of `Paint.getFlags`.
mod flag {
    pub const ANTI_ALIAS: i32 = 0x1;
    pub const FILTER_BITMAP: i32 = 0x2;
    pub const DITHER: i32 = 0x4;
    pub const UNDERLINE: i32 = 0x8;
    pub const STRIKE_THRU: i32 = 0x10;
    pub const FAKE_BOLD: i32 = 0x20;
    pub const LINEAR: i32 = 0x40;
    pub const SUBPIXEL: i32 = 0x80;
    pub const KERNING: i32 = 0x100;
    pub const EMBEDDED_BITMAPS: i32 = 0x400;
    pub const AUTO_HINTING: i32 = 0x800;
    /// Bits that only `getFlags` reads.
    pub const KEPT: i32 = DITHER | UNDERLINE | STRIKE_THRU | KERNING | EMBEDDED_BITMAPS | AUTO_HINTING;
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    /// Everything that is not about letters.
    pub draw: Paint,
    /// The bits of [`flag::KEPT`].
    kept: i32,
    pub size: f32,
    scale_x: f32,
    skew_x: f32,
    hinting: bool,
    fake_bold: bool,
    linear: bool,
    subpixel: bool,
    letter_spacing: f32,
    word_spacing: f32,
    features: Arc<str>,
    pub locales: Arc<LocaleList>,
    pub elegant: bool,
    pub start_edit: StartEdit,
    pub end_edit: EndEdit,
    /// None stands for the default of the platform.
    typeface: Option<Arc<Typeface>>,
    align: i32,
    shared: Arc<Shared>,
}

/// The Rust side of a `Paint`.
pub(crate) struct PaintPeer(pub Mutex<State>);

impl PaintPeer {
    /// How shapes are drawn.
    pub fn paint(&self) -> Paint {
        self.0.lock().draw.clone()
    }

    /// How letters are laid out and drawn.
    pub fn text(&self) -> TextStyle {
        self.0.lock().text()
    }
}

/// `Paint.reset` and a new paint.
fn plain() -> Paint {
    Paint { filter_bitmap: false, ..Paint::default() }
}

impl State {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            draw: plain(),
            kept: 0,
            size: 12.0,
            scale_x: 1.0,
            skew_x: 0.0,
            hinting: true,
            fake_bold: false,
            linear: false,
            subpixel: false,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            features: "".into(),
            locales: LocaleList::new(""),
            elegant: false,
            start_edit: StartEdit::None,
            end_edit: EndEdit::None,
            typeface: None,
            align: 0,
            shared,
        }
    }

    /// Sets what a new paint has, except the parts that the Java side resets by itself.
    fn reset(&mut self) {
        self.draw = plain();
        self.kept = 0;
        (self.size, self.scale_x, self.skew_x) = (12.0, 1.0, 0.0);
        self.hinting = true;
        (self.fake_bold, self.linear, self.subpixel) = (false, false, false);
    }

    fn flags(&self) -> i32 {
        let bit = |on: bool, bit: i32| if on { bit } else { 0 };
        self.kept
            | bit(self.draw.anti_alias, flag::ANTI_ALIAS)
            | bit(self.draw.filter_bitmap, flag::FILTER_BITMAP)
            | bit(self.fake_bold, flag::FAKE_BOLD)
            | bit(self.linear, flag::LINEAR)
            | bit(self.subpixel, flag::SUBPIXEL)
    }

    fn set_flags(&mut self, flags: i32) {
        let has = |bit: i32| flags & bit != 0;
        self.kept = flags & flag::KEPT;
        self.draw.anti_alias = has(flag::ANTI_ALIAS);
        self.draw.filter_bitmap = has(flag::FILTER_BITMAP);
        self.fake_bold = has(flag::FAKE_BOLD);
        self.linear = has(flag::LINEAR);
        self.subpixel = has(flag::SUBPIXEL);
    }

    fn keep(&mut self, bit: i32, on: bool) {
        self.kept = if on { self.kept | bit } else { self.kept & !bit };
    }

    pub fn typeface(&self) -> Option<Arc<Typeface>> {
        self.typeface.clone().or_else(|| self.shared.default_typeface())
    }

    /// # Panics
    /// If the platform has no fonts. The image is not complete then, and its first use of text finds it.
    pub fn text(&self) -> TextStyle {
        let typeface = self.typeface().expect("the platform image has fonts");
        TextStyle {
            fonts: typeface.fonts.clone(),
            style: typeface.style,
            // Without linear text, layouts see whole sizes only.
            size: if self.linear { self.size } else { self.size.trunc() },
            scale_x: self.scale_x,
            skew_x: self.skew_x,
            letter_spacing: self.letter_spacing,
            word_spacing: self.word_spacing,
            locales: self.locales.clone(),
            variant: if self.elegant { Variant::Elegant } else { Variant::Default },
            features: self.features.clone(),
            fake_bold: self.fake_bold,
            linear: self.linear,
            subpixel: self.subpixel,
            hinting: self.hinting,
        }
    }

    pub fn font_style(&self) -> (f32, f32, f32, bool, bool) {
        (self.size, self.scale_x, self.skew_x, self.fake_bold, self.linear || !self.hinting)
    }

    /// The part of the width of a text that lies left of its point: `Paint.Align`.
    pub fn align(&self) -> f32 {
        match self.align {
            1 => 0.5,
            2 => 1.0,
            _ => 0.0,
        }
    }

    /// Whether letters have a line below them, and one through them.
    pub fn lines(&self) -> (bool, bool) {
        (self.kept & flag::UNDERLINE != 0, self.kept & flag::STRIKE_THRU != 0)
    }

    fn is_same_for_measuring(&self, o: &Self) -> bool {
        let fonts = |s: &Self| s.typeface().map(|t| (t.fonts.id(), t.style));
        let numbers =
            |s: &Self| [s.size, s.scale_x, s.skew_x, s.letter_spacing, s.word_spacing].map(f32::to_bits);
        let switches = |s: &Self| (s.fake_bold, s.linear, s.subpixel, s.hinting, s.elegant);
        numbers(self) == numbers(o)
            && switches(self) == switches(o)
            && self.locales.id() == o.locales.id()
            && self.features == o.features
            && fonts(self) == fonts(o)
    }
}

/// A colour of `Color.pack`: an `int` in the upper half, or four small floats with the number of a colour space.
fn color_of_long(color: i64) -> Color {
    let color = color as u64;
    if color & 0x3f == 0 {
        return Color::from_argb((color >> 32) as u32);
    }
    let part = |shift: u32| f16_to_f32((color >> shift) as u16);
    Color::new(part(48), part(32), part(16), ((color >> 6) & 0x3ff) as f32 / 1023.0)
}

type P = Peer<PaintPeer>;

pub(super) fn register(reg: &mut Registry) {
    /// A method that changes the state.
    macro_rules! set {
        ($class:ident, $name:literal, $descriptor:literal, |$state:ident $(, $arg:ident: $type:ty)*| $body:expr) => {
            $class.method($name, $descriptor, |_: &Env, paint: P $(, $arg: $type)*| {
                let $state = &mut *paint.0.lock();
                $body;
            })
        };
    }
    /// A method that reads the state.
    macro_rules! get {
        ($class:ident, $name:literal, $descriptor:literal, |$state:ident| $body:expr) => {
            $class.method($name, $descriptor, |_: &Env, paint: P| {
                let $state = &*paint.0.lock();
                $body
            })
        };
    }
    let mut class = reg.class("android/graphics/Paint");
    let class = &mut class;
    class
        .method("nInit", "()J", |env: &Env| Peer::new(env, PaintPeer(Mutex::new(State::new(shared(env))))))
        .method("nInitWithPaint", "(J)J", |env: &Env, from: P| {
            let copy = from.0.lock().clone();
            Peer::new(env, PaintPeer(Mutex::new(copy)))
        })
        .method("nGetNativeFinalizer", "()J", |env: &Env| P::finalizer(env))
        .method("nSet", "(JJ)V", |_: &Env, to: P, from: P| {
            let copy = from.0.lock().clone();
            *to.0.lock() = copy;
        })
        .method("nEqualsForTextMeasurement", "(JJ)Z", |_: &Env, a: P, b: P| {
            let a = a.0.lock().clone();
            a.is_same_for_measuring(&b.0.lock())
        });
    set!(class, "nReset", "(J)V", |s| s.reset());
    get!(class, "nGetFlags", "(J)I", |s| s.flags());
    set!(class, "nSetFlags", "(JI)V", |s, flags: i32| s.set_flags(flags));
    get!(class, "nGetHinting", "(J)I", |s| i32::from(s.hinting));
    set!(class, "nSetHinting", "(JI)V", |s, mode: i32| s.hinting = mode != 0);
    set!(class, "nSetAntiAlias", "(JZ)V", |s, on: bool| s.draw.anti_alias = on);
    set!(class, "nSetFilterBitmap", "(JZ)V", |s, on: bool| s.draw.filter_bitmap = on);
    set!(class, "nSetLinearText", "(JZ)V", |s, on: bool| s.linear = on);
    set!(class, "nSetSubpixelText", "(JZ)V", |s, on: bool| s.subpixel = on);
    set!(class, "nSetFakeBoldText", "(JZ)V", |s, on: bool| s.fake_bold = on);
    set!(class, "nSetUnderlineText", "(JZ)V", |s, on: bool| s.keep(flag::UNDERLINE, on));
    set!(class, "nSetStrikeThruText", "(JZ)V", |s, on: bool| s.keep(flag::STRIKE_THRU, on));
    set!(class, "nSetDither", "(JZ)V", |s, on: bool| s.keep(flag::DITHER, on));
    get!(class, "nGetStyle", "(J)I", |s| s.draw.style as i32);
    set!(class, "nSetStyle", "(JI)V", |s, style: i32| {
        s.draw.style = match style {
            1 => Style::Stroke,
            2 => Style::FillAndStroke,
            _ => Style::Fill,
        }
    });
    set!(class, "nSetColor", "(JI)V", |s, color: i32| s.draw.color = Color::from_argb(color as u32));
    set!(class, "nSetColor", "(JJJ)V", |s, _space: i64, color: i64| s.draw.color = color_of_long(color));
    set!(class, "nSetAlpha", "(JI)V", |s, alpha: i32| {
        s.draw.color = s.draw.color.with_alpha(alpha.clamp(0, 255) as f32 / 255.0);
    });
    get!(class, "nGetStrokeWidth", "(J)F", |s| s.draw.stroke.width);
    set!(class, "nSetStrokeWidth", "(JF)V", |s, width: f32| {
        if width >= 0.0 {
            s.draw.stroke.width = width;
        }
    });
    get!(class, "nGetStrokeMiter", "(J)F", |s| s.draw.stroke.miter);
    set!(class, "nSetStrokeMiter", "(JF)V", |s, miter: f32| {
        if miter >= 0.0 {
            s.draw.stroke.miter = miter;
        }
    });
    get!(class, "nGetStrokeCap", "(J)I", |s| s.draw.stroke.cap as i32);
    set!(class, "nSetStrokeCap", "(JI)V", |s, cap: i32| {
        s.draw.stroke.cap =
            [Cap::Butt, Cap::Round, Cap::Square].get(cap as usize).copied().unwrap_or_default();
    });
    get!(class, "nGetStrokeJoin", "(J)I", |s| s.draw.stroke.join as i32);
    set!(class, "nSetStrokeJoin", "(JI)V", |s, join: i32| {
        s.draw.stroke.join =
            [Join::Miter, Join::Round, Join::Bevel].get(join as usize).copied().unwrap_or_default();
    });
    set!(class, "nSetXfermode", "(JI)V", |s, mode: i32| {
        s.draw.blender = Blender::Mode(BlendMode::from_index(mode as u32).unwrap_or_default());
    });
    set!(class, "nSetShadowLayer", "(JFFFJJ)V", |s, r: f32, x: f32, y: f32, _space: i64, color: i64| {
        s.draw.shadow = ShadowLayer::new(r, x, y, color_of_long(color));
    });
    get!(class, "nHasShadowLayer", "(J)Z", |s| s.draw.shadow.is_some());
    class.method("nSetTypeface", "(JJ)V", |_: &Env, paint: P, face: Option<Peer<TypefacePeer>>| {
        paint.0.lock().typeface = face.map(|f| f.typeface());
    });
    get!(class, "nGetTextAlign", "(J)I", |s| s.align);
    set!(class, "nSetTextAlign", "(JI)V", |s, align: i32| s.align = align);
    class.method("nSetTextLocales", "(JLjava/lang/String;)I", |_: &Env, paint: P, tags: String| {
        let list = LocaleList::new(&tags);
        let mut state = paint.0.lock();
        state.shared.locales.lock().insert(list.id(), list.clone());
        state.locales = list;
        state.locales.id() as i32
    });
    set!(class, "nSetTextLocalesByMinikinLocaleListId", "(JI)V", |s, id: i32| {
        let list = s.shared.locales.lock().get(&(id as u32)).cloned();
        s.locales = list.unwrap_or_else(|| s.locales.clone());
    });
    class.method(
        "nSetFontFeatureSettings",
        "(JLjava/lang/String;)V",
        |_: &Env, paint: P, features: Option<String>| {
            paint.0.lock().features = features.unwrap_or_default().into();
        },
    );
    get!(class, "nIsElegantTextHeight", "(J)Z", |s| s.elegant);
    set!(class, "nSetElegantTextHeight", "(JZ)V", |s, on: bool| s.elegant = on);
    get!(class, "nGetTextSize", "(J)F", |s| s.size);
    set!(class, "nSetTextSize", "(JF)V", |s, size: f32| {
        if size >= 0.0 {
            s.size = size;
        }
    });
    get!(class, "nGetTextScaleX", "(J)F", |s| s.scale_x);
    set!(class, "nSetTextScaleX", "(JF)V", |s, scale: f32| s.scale_x = scale);
    get!(class, "nGetTextSkewX", "(J)F", |s| s.skew_x);
    set!(class, "nSetTextSkewX", "(JF)V", |s, skew: f32| s.skew_x = skew);
    get!(class, "nGetLetterSpacing", "(J)F", |s| s.letter_spacing);
    set!(class, "nSetLetterSpacing", "(JF)V", |s, spacing: f32| s.letter_spacing = spacing);
    get!(class, "nGetWordSpacing", "(J)F", |s| s.word_spacing);
    set!(class, "nSetWordSpacing", "(JF)V", |s, spacing: f32| s.word_spacing = spacing);
    get!(class, "nGetStartHyphenEdit", "(J)I", |s| s.start_edit as i32);
    set!(class, "nSetStartHyphenEdit", "(JI)V", |s, edit: i32| {
        s.start_edit = StartEdit::from_index(edit as u32).unwrap_or_default();
    });
    get!(class, "nGetEndHyphenEdit", "(J)I", |s| s.end_edit as i32);
    set!(class, "nSetEndHyphenEdit", "(JI)V", |s, edit: i32| {
        s.end_edit = EndEdit::from_index(edit as u32).unwrap_or_default();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_long_colours() {
        assert_eq!(color_of_long(0xff80_0040_0000_0000_u64 as i64).to_argb(), 0xff80_0040);
        // Half floats 1.0, 0.0 and 0.5 with full alpha in Display P3.
        let packed = 0x3c00_0000_3800_0000_u64 | 0x3ff << 6 | 7;
        let color = color_of_long(packed as i64);
        assert_eq!((color.r, color.g, color.b, color.a), (1.0, 0.0, 0.5, 1.0));
    }
}
