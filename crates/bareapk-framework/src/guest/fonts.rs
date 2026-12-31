//! `ASystemFontIterator`, `AFontMatcher` and `AFont`: the fonts of the platform for machine code that draws text itself.

use std::sync::Arc;

use bareapk_gfx::text::{FontEntry, FontFamily, FontStyle, LocaleList, Variant, Variation};
use bareapk_native::{Loan, Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, Library, text};
use crate::natives::text::Shared;

/// More units of a text than this are no text.
const MOST: usize = 1 << 20;

/// A font with its texts, which stay as long as it.
pub(super) struct Font {
    path: Loan,
    locales: Option<Loan>,
    style: FontStyle,
    /// Its number in a file with several.
    index: u32,
    axes: Vec<Variation>,
}

/// The fonts that an iterator has not given yet.
pub(super) struct Walk(Mutex<std::vec::IntoIter<(Arc<FontFamily>, Arc<FontEntry>)>>);

/// What a font shall be like.
#[derive(Default)]
struct Wish {
    style: FontStyle,
    locales: String,
    variant: Variant,
}

#[derive(Default)]
pub(super) struct Matcher(Mutex<Wish>);

impl Guest {
    fn all_text(&self) -> Option<Arc<Shared>> {
        Some(crate::natives::text::of(&*self.vm()?))
    }

    /// The name of a font for the app. 0 for one that has no file.
    fn lend_font(&self, t: &Thread, family: &FontFamily, entry: &FontEntry) -> Option<u64> {
        let (path, index, axes) = entry.place()?;
        let path = self.all_text()?.device_path(&path.to_string_lossy());
        let locales = family.locales().tags();
        let locales = (!locales.is_empty()).then(|| t.process().lend_text(&locales)).transpose().ok()?;
        let path = t.process().lend_text(&path).ok()?;
        let font = Font { path, locales, style: entry.style, index, axes: axes.to_vec() };
        Some(self.fonts.lend(Arc::new(font)))
    }
}

fn font<R>(g: &Guest, t: &Thread, f: impl FnOnce(&Font) -> R) -> Option<R> {
    g.fonts.get(t.argument(0)).map(|font| f(&font))
}

fn axis(g: &Guest, t: &Thread) -> Option<Variation> {
    font(g, t, |f| f.axes.get(t.argument(1) as u32 as usize).copied())?
}

fn wish(g: &Guest, t: &Thread, f: impl FnOnce(&mut Wish)) -> Answer {
    if let Some(matcher) = g.matchers.get(t.argument(0)) {
        f(&mut matcher.0.lock());
    }
    Ok(0)
}

fn open_walk(g: &Guest, _: &mut Thread) -> Answer {
    let families = g.all_text().and_then(|text| Some(text.all_fonts()?.families())).unwrap_or_default();
    let mut all: Vec<(Arc<FontFamily>, Arc<FontEntry>)> = Vec::new();
    for family in families {
        for entry in family.fonts() {
            // A font can stand behind several names.
            if entry.place().is_some() && !all.iter().any(|(_, known)| known.place() == entry.place()) {
                all.push((family.clone(), entry.clone()));
            }
        }
    }
    Ok(g.walks.lend(Arc::new(Walk(Mutex::new(all.into_iter())))))
}

fn next(g: &Guest, t: &mut Thread) -> Answer {
    let next = g.walks.get(t.argument(0)).and_then(|walk| walk.0.lock().next());
    Ok(next.and_then(|(family, entry)| g.lend_font(t, &family, &entry)).unwrap_or(0))
}

fn set_style(g: &Guest, t: &mut Thread) -> Answer {
    let (weight, italic) = (t.argument(1) as u16, t.argument(2) as u8 != 0);
    wish(g, t, |wish| wish.style = FontStyle { weight: weight.clamp(1, 1000), italic })
}

fn set_locales(g: &Guest, t: &mut Thread) -> Answer {
    let locales = text(t.argument(1)).unwrap_or_default();
    wish(g, t, |wish| wish.locales = locales)
}

fn set_variant(g: &Guest, t: &mut Thread) -> Answer {
    let variant = match t.argument(1) as u32 {
        1 => Variant::Compact,
        2 => Variant::Elegant,
        _ => Variant::Default,
    };
    wish(g, t, |wish| wish.variant = variant)
}

/// The font for the start of a text, and how many units of the text it can draw.
fn find(g: &Guest, t: &Thread) -> Option<u64> {
    let (name, at, len, to) =
        (text(t.argument(1)), t.argument(2), t.argument(3) as u32 as usize, t.argument(4));
    let bytes = user::read_bytes(at, len.min(MOST) * 2).ok()?;
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|unit| u16::from_ne_bytes(*unit)).collect();
    let matcher = g.matchers.get(t.argument(0))?;
    let wish = matcher.0.lock();
    let fonts = g.all_text()?.all_fonts()?;
    let face = name.and_then(|name| fonts.typeface(&name)).unwrap_or_else(|| fonts.default_typeface());
    let runs = face.fonts.itemize(&units, &LocaleList::new(&wish.locales), wish.variant);
    let run = runs.first()?;
    // A font of the computer is no file that the app can open.
    let families = run.families.iter().map(|i| face.fonts.family(*i));
    let own = families.chain(face.fonts.families().iter().cloned());
    let found = own.filter_map(|family| {
        let entry = family.closest_entry(wish.style)?.clone();
        entry.place().is_some().then_some((family, entry))
    });
    let (family, entry) = { found }.next()?;
    if to != 0 {
        user::write(to, run.end as u32).ok()?;
    }
    g.lend_font(t, &family, &entry)
}

pub(super) fn register(library: Library) -> Library {
    library
        .functions(&[
            ("ASystemFontIterator_open", open_walk),
            ("ASystemFontIterator_next", next),
            ("ASystemFontIterator_close", |g, t| Ok(g.walks.release(t.argument(0)) as u64)),
            ("AFontMatcher_create", |g, _| Ok(g.matchers.lend(Arc::default()))),
            ("AFontMatcher_destroy", |g, t| Ok(g.matchers.release(t.argument(0)) as u64)),
            ("AFontMatcher_setStyle", set_style),
            ("AFontMatcher_setLocales", set_locales),
            ("AFontMatcher_setFamilyVariant", set_variant),
            ("AFontMatcher_match", |g, t| Ok(find(g, t).unwrap_or(0))),
            ("AFont_close", |g, t| Ok(g.fonts.release(t.argument(0)) as u64)),
            ("AFont_getFontFilePath", |g, t| Ok(font(g, t, |f| f.path.address()).unwrap_or(0))),
            ("AFont_getWeight", |g, t| Ok(font(g, t, |f| f.style.weight.into()).unwrap_or(0))),
            ("AFont_isItalic", |g, t| Ok(font(g, t, |f| f.style.italic.into()).unwrap_or(0))),
            ("AFont_getLocale", |g, t| {
                Ok(font(g, t, |f| f.locales.as_ref().map_or(0, Loan::address)).unwrap_or(0))
            }),
            ("AFont_getCollectionIndex", |g, t| Ok(font(g, t, |f| f.index.into()).unwrap_or(0))),
            ("AFont_getAxisCount", |g, t| Ok(font(g, t, |f| f.axes.len() as u64).unwrap_or(0))),
            ("AFont_getAxisTag", |g, t| Ok(axis(g, t).map_or(0, |a| u32::from_be_bytes(a.tag)).into())),
        ])
        .floats(&[("AFont_getAxisValue", |g, t| axis(g, t).map_or(0.0, |a| a.value))])
}
