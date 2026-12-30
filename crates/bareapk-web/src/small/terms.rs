//! The words and lists that properties have as their values.

use super::css::{Tok, commas, words};
use super::style::{Align, Display, LineHeight, LineStyle, Mark, Own, Place, Shadow, White};
use super::values::{Colour, Length, Units, colour, length};

pub(super) fn is_inherited(name: &str) -> bool {
    const NAMES: [&str; 14] = [
        "color",
        "font",
        "font-size",
        "font-family",
        "font-weight",
        "font-style",
        "line-height",
        "text-align",
        "text-indent",
        "letter-spacing",
        "word-spacing",
        "text-transform",
        "white-space",
        "visibility",
    ];
    NAMES.contains(&name) || name.starts_with("list-style")
}

/// One to four values for four sides.
pub(super) fn four(all: &[Length]) -> Option<[Length; 4]> {
    Some(match all {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d] => [*a, *b, *c, *d],
        _ => return None,
    })
}

pub(super) fn display(word: &str, parts: &[&[Tok]]) -> Option<Display> {
    // `block flex` and the other forms with two words.
    let word = if parts.len() == 2 && word == "block" { parts[1][0].ident()? } else { word.to_owned() };
    Some(match word.as_str() {
        "none" => Display::None,
        "inline" => Display::Inline,
        "inline-block" => Display::InlineBlock,
        "block" | "flow-root" | "flow" => Display::Block,
        "list-item" => Display::ListItem,
        "flex" | "-webkit-flex" | "-webkit-box" => Display::Flex,
        "inline-flex" => Display::InlineFlex,
        "table" => Display::Table,
        "inline-table" => Display::InlineTable,
        "table-row-group" => Display::RowGroup,
        "table-header-group" => Display::HeaderGroup,
        "table-footer-group" => Display::FooterGroup,
        "table-row" => Display::Row,
        "table-cell" => Display::Cell,
        "table-column" | "table-column-group" => Display::Column,
        "table-caption" => Display::Caption,
        "contents" => Display::Contents,
        _ => return None,
    })
}

pub(super) fn line_style(word: &str) -> Option<LineStyle> {
    Some(match word {
        "none" | "hidden" => LineStyle::None,
        "solid" => LineStyle::Solid,
        "dashed" => LineStyle::Dashed,
        "dotted" => LineStyle::Dotted,
        "double" => LineStyle::Double,
        "groove" => LineStyle::Groove,
        "ridge" => LineStyle::Ridge,
        "inset" => LineStyle::Inset,
        "outset" => LineStyle::Outset,
        _ => return None,
    })
}

pub(super) fn border_width(tok: &Tok, units: &Units) -> Option<f32> {
    match tok.ident().as_deref() {
        Some("thin") => Some(1.0),
        Some("medium") => Some(3.0),
        Some("thick") => Some(5.0),
        Some(_) => None,
        None => length(tok, units)?.against(0.0).filter(|w| *w >= 0.0),
    }
}

pub(super) fn border(own: &mut Own, sides: &[usize], parts: &[&[Tok]], units: &Units, text: u32) {
    for side in sides {
        (own.border[*side], own.border_style[*side], own.border_color[*side]) = (3.0, LineStyle::None, None);
        for part in parts {
            for kind in ["width", "style", "color"] {
                border_part(own, *side, kind, part, units, text);
            }
        }
    }
}

pub(super) fn border_part(own: &mut Own, side: usize, kind: &str, part: &[Tok], units: &Units, text: u32) {
    let first = &part[0];
    match kind {
        "width" => own.border[side] = border_width(first, units).unwrap_or(own.border[side]),
        "style" => {
            let style = first.ident().and_then(|w| line_style(&w));
            own.border_style[side] = style.unwrap_or(own.border_style[side]);
        }
        _ => match colour(first) {
            Some(Colour::Is(c)) => own.border_color[side] = Some(c),
            Some(Colour::OfText) => own.border_color[side] = Some(text),
            None => {}
        },
    }
}

/// One shadow outside of the box, without a change of its size.
pub(super) fn shadow(value: &[Tok], units: &Units, text: u32) -> Option<Shadow> {
    if value.contains(&Tok::Comma) {
        return None;
    }
    let mut numbers = Vec::new();
    let mut color = text;
    for part in words(value) {
        if let Some(l) = length(&part[0], units).and_then(|l| l.against(0.0)) {
            numbers.push(l);
        } else {
            color = match colour(&part[0])? {
                Colour::Is(c) => c,
                Colour::OfText => text,
            };
        }
    }
    let (x, y) = (*numbers.first()?, *numbers.get(1)?);
    let spread = numbers.get(3).copied().unwrap_or(0.0);
    (spread == 0.0).then_some(Shadow { x, y, blur: numbers.get(2).copied().unwrap_or(0.0), color })
}

pub(super) fn font_size(tok: &Tok, around: f32, units: &Units) -> Option<f32> {
    let word = tok.ident().unwrap_or_default();
    // The sizes of browsers for letters of 16 pixels.
    let size = match word.as_str() {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "larger" => around * 1.2,
        "smaller" => around / 1.2,
        _ => length(tok, &Units { em: around, ..*units })?.against(around)?,
    };
    (size >= 0.0).then_some(size)
}

pub(super) fn weight(tok: &Tok, around: u16) -> Option<u16> {
    match (tok, tok.ident().as_deref()) {
        (Tok::Num(n), _) => Some(n.clamp(1.0, 1000.0) as u16),
        (_, Some("normal")) => Some(400),
        (_, Some("bold")) => Some(700),
        (_, Some("bolder")) => Some(match around {
            0..350 => 400,
            350..600 => 700,
            _ => 900.max(around),
        }),
        (_, Some("lighter")) => Some(match around {
            0..550 => 100.min(around),
            550..750 => 400,
            _ => 700,
        }),
        _ => None,
    }
}

pub(super) fn line_height(tok: &Tok, units: &Units) -> Option<LineHeight> {
    match tok {
        Tok::Num(n) if *n >= 0.0 => Some(LineHeight::Times(*n)),
        t if t.is("normal") => Some(LineHeight::Normal),
        t => length(t, units)?.against(units.em).filter(|px| *px >= 0.0).map(LineHeight::Px),
    }
}

pub(super) fn families(value: &[Tok]) -> Vec<String> {
    let name = |part: &[Tok]| {
        let words: Vec<&str> = part
            .iter()
            .filter_map(|t| match t {
                Tok::Str(text) | Tok::Ident(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        words.join(" ")
    };
    commas(value).map(name).filter(|n| !n.is_empty()).collect()
}

pub(super) fn align(word: &str) -> Option<Align> {
    Some(match word {
        "start" => Align::Start,
        "end" => Align::End,
        "left" => Align::Left,
        "right" => Align::Right,
        "center" => Align::Center,
        "justify" => Align::Justify,
        "-webkit-center" => Align::CenterAll,
        "-webkit-right" => Align::RightAll,
        "-webkit-left" => Align::LeftAll,
        "-internal-center" => Align::HeaderCell,
        _ => return None,
    })
}

pub(super) fn white(word: &str) -> Option<White> {
    Some(match word {
        "normal" => White::Normal,
        "nowrap" => White::NoWrap,
        "pre" => White::Pre,
        "pre-wrap" => White::PreWrap,
        "pre-line" => White::PreLine,
        "break-spaces" => White::BreakSpaces,
        _ => return None,
    })
}

pub(super) fn mark(word: &str) -> Option<Mark> {
    Some(match word {
        "none" => Mark::None,
        "disc" => Mark::Disc,
        "circle" => Mark::Circle,
        "square" => Mark::Square,
        "decimal" => Mark::Decimal,
        "decimal-leading-zero" => Mark::DecimalZero,
        "lower-alpha" | "lower-latin" => Mark::LowerAlpha,
        "upper-alpha" | "upper-latin" => Mark::UpperAlpha,
        "lower-roman" => Mark::LowerRoman,
        "upper-roman" => Mark::UpperRoman,
        "disclosure-closed" => Mark::Closed,
        "disclosure-open" => Mark::Open,
        _ => return None,
    })
}

pub(super) fn place(parts: &[&[Tok]]) -> Option<Place> {
    // `safe center` and `first baseline` have the word at the end.
    Some(match parts.last()?[0].ident()?.as_str() {
        "start" | "flex-start" | "left" | "self-start" => Place::Start,
        "end" | "flex-end" | "right" | "self-end" => Place::End,
        "center" => Place::Center,
        "stretch" => Place::Stretch,
        "baseline" => Place::Baseline,
        "space-between" => Place::Between,
        "space-around" => Place::Around,
        "space-evenly" => Place::Evenly,
        _ => return None,
    })
}

pub(super) fn flex(own: &mut Own, word: &str, parts: &[&[Tok]], units: &Units) {
    match word {
        "none" => return (own.grow, own.shrink, own.basis) = (0.0, 0.0, Length::Auto),
        "auto" => return (own.grow, own.shrink, own.basis) = (1.0, 1.0, Length::Auto),
        "initial" => return (own.grow, own.shrink, own.basis) = (0.0, 1.0, Length::Auto),
        _ => {}
    }
    let (mut numbers, mut basis) = (Vec::new(), None);
    for part in parts {
        match &part[0] {
            Tok::Num(n) if numbers.len() < 2 => numbers.push(*n),
            t => basis = length(t, units).or(basis),
        }
    }
    own.grow = numbers.first().copied().unwrap_or(1.0);
    own.shrink = numbers.get(1).copied().unwrap_or(1.0);
    own.basis = basis.unwrap_or(Length::Percent(0.0));
}
