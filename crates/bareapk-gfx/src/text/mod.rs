//! Fonts, shaping, directions, cursors and line breaks, with the results of Android.

mod bidi;
mod breaks;
mod chars;
mod color;
mod cursor;
mod family;
mod font;
mod host;
mod hyphen;
mod layout;
mod lines;
mod locale;
mod measured;
pub(crate) mod shape;
mod system;
pub mod unicode;

pub(crate) use color::{box_of as color_glyph_box, draw as draw_color_glyph};

/// The outline with the thicker lines of an artificial bold.
pub(crate) fn embolden(path: &crate::path::Path, units_per_em: u16) -> crate::path::Path {
    font::emboldened(path, units_per_em as f32 / font::BOLDER)
}

pub use bidi::{Bidi, DirectionRun, runs as direction_runs};
pub use breaks::{BreakRules, IcuData, LineBreakStyle, WordBreaker};
pub use cursor::{
    CursorMove, advance_to, distribute, is_break as is_grapheme_break, move_cursor, offset_for,
};
pub use family::{Chosen, FontCollection, FontEntry, FontFamily, FontRun, FontStyle, Typeface, Variant};
pub use font::{Axis, ColorKind, Face, FontSource, Metrics, Scaled, Variation};
pub use host::HostFonts;
pub use hyphen::{Division, EndEdit, HyphenEdits, Hyphenator, Hyphenators, StartEdit, pack_edits};
pub use layout::{Layout, bounds as text_bounds, clear_cache, extent, measure};
pub use lines::{Hyphenation, Line, LineOptions, Strategy, break_lines};
pub use locale::{EmojiStyle, German, Locale, LocaleList};
pub use measured::{HyphenBreak, MeasuredText, Run, RunKind};
pub use shape::{Extent, Glyph, TextStyle};
pub use system::{AliasConfig, FamilyConfig, FontConfig, FontConfigError, FontList, SystemFonts};
