//! Which character maps of a font can be trusted. The platform does not use maps whose ranges are out of order, so text
//! comes from another font then.

use std::collections::HashMap;

use read_fonts::TableProvider;
use read_fonts::tables::cmap::{Cmap14, CmapSubtable};

/// The maps of a font that are used.
#[derive(Clone, Copy, Debug)]
pub(super) struct CharMaps {
    pub letters: bool,
    pub variants: bool,
}

impl CharMaps {
    pub fn check(font: &read_fonts::FontRef) -> CharMaps {
        let Ok(cmap) = font.cmap() else { return CharMaps { letters: true, variants: true } };
        let tables = || {
            let of_text = |platform: u16, encoding: u16| platform == 0 || (platform == 3 && encoding != 0);
            cmap.encoding_records()
                .iter()
                .filter(move |r| of_text(r.platform_id() as u16, r.encoding_id()))
                .filter_map(|r| r.subtable(cmap.offset_data()).ok())
        };
        // The map for all characters goes before the one for the first 65536.
        let wide = tables().find_map(|t| match t {
            CmapSubtable::Format12(t) => {
                Some(in_order(t.groups().iter().map(|g| (g.start_char_code(), g.end_char_code()))))
            }
            _ => None,
        });
        let narrow = || {
            tables().find_map(|t| match t {
                CmapSubtable::Format4(t) => {
                    let ends = t.end_code().iter().map(|v| u32::from(v.get()));
                    Some(in_order(t.start_code().iter().map(|v| u32::from(v.get())).zip(ends)))
                }
                _ => None,
            })
        };
        let variants = tables().all(|t| match t {
            CmapSubtable::Format14(t) => variants_in_order(&t),
            _ => true,
        });
        CharMaps { letters: wide.or_else(narrow).unwrap_or(true), variants }
    }
}

/// A character for each glyph.
pub(super) fn characters(font: &read_fonts::FontRef) -> HashMap<u32, char> {
    let mut out = HashMap::new();
    let mut add = |c: u32, glyph: u32| {
        if let Some(c) = char::from_u32(c).filter(|_| glyph != 0) {
            // The first character is the plain one. Later ones that share its glyph are rare forms.
            out.entry(glyph).or_insert(c);
        }
    };
    let Ok(cmap) = font.cmap() else { return out };
    for record in cmap.encoding_records() {
        match record.subtable(cmap.offset_data()) {
            Ok(CmapSubtable::Format4(t)) => t.iter().for_each(|(c, g)| add(c, g.to_u32())),
            Ok(CmapSubtable::Format12(t)) => t.iter().for_each(|(c, g)| add(c, g.to_u32())),
            _ => {}
        }
    }
    out
}

/// First and last character of each range.
fn in_order(ranges: impl Iterator<Item = (u32, u32)>) -> bool {
    let mut next = 0;
    ranges.into_iter().all(|(first, last)| {
        let fits = first >= next && last >= first;
        next = last.saturating_add(1);
        fits
    })
}

fn variants_in_order(t: &Cmap14) -> bool {
    let data = t.offset_data();
    t.var_selector().iter().all(|s| {
        let usual = s.default_uvs(data).and_then(Result::ok).is_none_or(|u| {
            in_order(u.ranges().iter().map(|r| {
                let first = r.start_unicode_value().to_u32();
                (first, first + u32::from(r.additional_count()))
            }))
        });
        let own = s.non_default_uvs(data).and_then(Result::ok).is_none_or(|u| {
            in_order(u.uvs_mapping().iter().map(|m| {
                let c = m.unicode_value().to_u32();
                (c, c)
            }))
        });
        usual && own
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_must_rise() {
        assert!(in_order([(1, 3), (4, 4), (9, 20)].into_iter()));
        assert!(!in_order([(9, 20), (1, 3)].into_iter()));
        assert!(!in_order([(1, 3), (3, 4)].into_iter()));
        assert!(!in_order([(5, 3)].into_iter()));
    }
}
