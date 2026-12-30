//! The style of each element: what the rules, the attributes and the elements around it make of it.

use std::collections::HashMap;
use std::sync::Arc;

use super::cascade::Doubts;
use super::css::{Tok, trim, words};
use super::terms::{
    align, border, border_part, display, families, flex, font_size, four, is_inherited, line_height,
    line_style, mark, place, shadow, weight, white,
};
use super::values::{Colour, Length, Units, colour, length};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Display {
    None,
    #[default]
    Inline,
    InlineBlock,
    Block,
    ListItem,
    Flex,
    InlineFlex,
    Table,
    InlineTable,
    RowGroup,
    HeaderGroup,
    FooterGroup,
    Row,
    Cell,
    Column,
    Caption,
    Contents,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Times(f32),
    Px(f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
    /// `-webkit-center` and its two relatives, which also move the blocks inside.
    CenterAll,
    RightAll,
    LeftAll,
    /// Of `th`: the middle, unless the element around it says something else.
    HeaderCell,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    AsIs,
    Upper,
    Lower,
    Capital,
}

/// `white-space`: what happens to spaces and line ends, and whether lines are divided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum White {
    #[default]
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

impl White {
    pub fn keeps_spaces(self) -> bool {
        matches!(self, White::Pre | White::PreWrap | White::BreakSpaces)
    }

    pub fn keeps_lines(self) -> bool {
        self.keeps_spaces() || self == White::PreLine
    }

    pub fn wraps(self) -> bool {
        !matches!(self, White::NoWrap | White::Pre)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Vertical {
    #[default]
    Baseline,
    Sub,
    Super,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Raised(f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    DecimalZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    Closed,
    Open,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineStyle {
    #[default]
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
}

/// Alignment in a flexible box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Start,
    End,
    Center,
    Stretch,
    Baseline,
    Between,
    Around,
    Evenly,
}

/// What elements get from the one around them.
#[derive(Clone, Debug)]
pub struct Inherited {
    pub color: u32,
    pub font_size: f32,
    pub families: Arc<Vec<String>>,
    pub weight: u16,
    pub is_italic: bool,
    pub is_small_caps: bool,
    pub line_height: LineHeight,
    pub align: Align,
    pub indent: Length,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub case: Case,
    pub white: White,
    pub is_visible: bool,
    pub mark: Mark,
    pub is_mark_inside: bool,
    pub spacing: (f32, f32),
    pub collapses: bool,
    pub is_caption_below: bool,
    pub is_rtl: bool,
    /// Long words may be divided anywhere: only when they do not fit, or always.
    pub breaks_words: bool,
    pub breaks_all: bool,
    pub variables: Arc<HashMap<String, Vec<Tok>>>,
}

/// Lines through or beside letters. They belong to an element and go through everything inside of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lines {
    pub under: bool,
    pub over: bool,
    pub through: bool,
    pub style: LineStyle,
    pub color: Option<u32>,
}

impl Lines {
    pub fn is_none(&self) -> bool {
        !self.under && !self.over && !self.through
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub color: u32,
}

/// What belongs to one element alone. Sides are top, right, bottom, left.
#[derive(Clone, Debug)]
pub struct Own {
    pub display: Display,
    pub position: Position,
    pub inset: [Length; 4],
    pub width: Length,
    pub height: Length,
    pub least: (Length, Length),
    pub most: (Length, Length),
    pub is_border_box: bool,
    pub margin: [Length; 4],
    pub padding: [Length; 4],
    pub border: [f32; 4],
    pub border_style: [LineStyle; 4],
    pub border_color: [Option<u32>; 4],
    pub radius: [Length; 4],
    pub background: u32,
    pub shadow: Option<Shadow>,
    pub opacity: f32,
    pub lines: Lines,
    pub vertical: Vertical,
    pub clips: (bool, bool),
    pub has_ellipsis: bool,
    /// Text of `::before` and `::after`. None for elements, and for parts without a text.
    pub content: Option<String>,
    pub is_column: bool,
    pub is_reverse: bool,
    pub wraps: bool,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Length,
    pub order: i32,
    pub gap: (Length, Length),
    pub align_items: Option<Place>,
    pub align_self: Option<Place>,
    pub align_content: Option<Place>,
    pub justify: Option<Place>,
    pub is_fixed_table: bool,
}

#[derive(Clone, Debug)]
pub struct Style {
    pub inherited: Inherited,
    pub own: Own,
}

impl Default for Own {
    fn default() -> Self {
        Own {
            display: Display::Inline,
            position: Position::Static,
            inset: [Length::Auto; 4],
            width: Length::Auto,
            height: Length::Auto,
            least: (Length::Auto, Length::Auto),
            most: (Length::Auto, Length::Auto),
            is_border_box: false,
            margin: [Length::ZERO; 4],
            padding: [Length::ZERO; 4],
            // `medium`, which only counts when there is a line.
            border: [3.0; 4],
            border_style: [LineStyle::None; 4],
            border_color: [None; 4],
            radius: [Length::ZERO; 4],
            background: 0,
            shadow: None,
            opacity: 1.0,
            lines: Lines::default(),
            vertical: Vertical::Baseline,
            clips: (false, false),
            has_ellipsis: false,
            content: None,
            is_column: false,
            is_reverse: false,
            wraps: false,
            grow: 0.0,
            shrink: 1.0,
            basis: Length::Auto,
            order: 0,
            gap: (Length::ZERO, Length::ZERO),
            align_items: None,
            align_self: None,
            align_content: None,
            justify: None,
            is_fixed_table: false,
        }
    }
}

impl Style {
    /// The style around the whole document.
    pub fn first(font_size: f32, family: &str, color: u32) -> Style {
        let inherited = Inherited {
            color,
            font_size,
            families: Arc::new(vec![family.to_owned()]),
            weight: 400,
            is_italic: false,
            is_small_caps: false,
            line_height: LineHeight::Normal,
            align: Align::Start,
            indent: Length::ZERO,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            case: Case::AsIs,
            white: White::Normal,
            is_visible: true,
            mark: Mark::Disc,
            is_mark_inside: false,
            spacing: (0.0, 0.0),
            collapses: false,
            is_caption_below: false,
            is_rtl: false,
            breaks_words: false,
            breaks_all: false,
            variables: Arc::default(),
        };
        Style { inherited, own: Own::default() }
    }

    /// The style of something inside before any rule counts.
    pub fn inside(&self) -> Style {
        Style { inherited: self.inherited.clone(), own: Own::default() }
    }

    /// Width of the border at a side.
    pub fn border(&self, side: usize) -> f32 {
        if self.own.border_style[side] == LineStyle::None { 0.0 } else { self.own.border[side] }
    }

    /// Applies one declaration without variables in it. What is wrong is left out, as the standard wants it.
    pub fn apply(&mut self, name: &str, value: &[Tok], around: &Style, units: &Units, doubts: &mut Doubts) {
        let value = trim(value);
        let Some(first) = value.first() else { return };
        let word = first.ident().unwrap_or_default();
        if value.len() == 1 {
            match word.as_str() {
                "inherit" => return self.copy(name, around, doubts),
                "initial" => return self.copy(name, &Style::first(16.0, "sans-serif", 0xff00_0000), doubts),
                "unset" | "revert" | "revert-layer" => {
                    if !is_inherited(name) {
                        self.copy(name, &Style::first(16.0, "sans-serif", 0xff00_0000), doubts);
                    } else {
                        self.copy(name, around, doubts);
                    }
                    return;
                }
                _ => {}
            }
        }
        let parts = words(value);
        let one = |t: &Tok| length(t, units);
        let sides = |allow_auto: bool| -> Option<[Length; 4]> {
            let all: Vec<Length> = parts.iter().map(|w| one(&w[0])).collect::<Option<_>>()?;
            if !allow_auto && all.contains(&Length::Auto) {
                return None;
            }
            four(&all)
        };
        let (own, text) = (&mut self.own, &mut self.inherited);
        let paint = |t: &Tok, of_text: u32| match colour(t)? {
            Colour::Is(c) => Some(c),
            Colour::OfText => Some(of_text),
        };
        let side = |suffix: &str| ["top", "right", "bottom", "left"].iter().position(|s| *s == suffix);
        match name {
            "display" => match display(&word, &parts) {
                Some(display) => own.display = display,
                None => doubts.add("display", &word),
            },
            "position" => match word.as_str() {
                "static" => own.position = Position::Static,
                "relative" => own.position = Position::Relative,
                "absolute" => own.position = Position::Absolute,
                _ => doubts.add("position", &word),
            },
            "float" if word != "none" => doubts.add("float", &word),
            "top" | "right" | "bottom" | "left" => {
                if let (Some(at), Some(l)) = (side(name), one(first)) {
                    own.inset[at] = l;
                }
            }
            "inset" => own.inset = sides(true).unwrap_or(own.inset),
            "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height" => {
                let l = match (word.as_str(), one(first)) {
                    ("none", _) => Length::Auto,
                    (_, Some(l)) => l,
                    ("fit-content" | "max-content" | "min-content", _) => return doubts.add(name, &word),
                    _ => return,
                };
                *match name {
                    "width" => &mut own.width,
                    "height" => &mut own.height,
                    "min-width" => &mut own.least.0,
                    "min-height" => &mut own.least.1,
                    "max-width" => &mut own.most.0,
                    _ => &mut own.most.1,
                } = l;
            }
            "box-sizing" => own.is_border_box = word == "border-box",
            "margin" => own.margin = sides(true).unwrap_or(own.margin),
            "padding" => own.padding = sides(false).unwrap_or(own.padding),
            "margin-block" | "margin-inline" | "padding-block" | "padding-inline" => {
                let all: Option<Vec<Length>> = parts.iter().map(|w| one(&w[0])).collect();
                let Some([a, rest @ ..]) = all.as_deref() else { return };
                let b = rest.first().unwrap_or(a);
                let to = if name.starts_with('m') { &mut own.margin } else { &mut own.padding };
                let (first, second) = if name.ends_with("block") { (0, 2) } else { (3, 1) };
                (to[first], to[second]) = (*a, *b);
            }
            "border-radius" => {
                // Ellipses get the radius of their first axis.
                let first = value.split(|t| *t == Tok::Delim('/')).next().unwrap_or(value);
                let all: Option<Vec<Length>> = words(first).iter().map(|w| one(&w[0])).collect();
                if let Some(all) = all.and_then(|a| four(&a)) {
                    own.radius = all;
                }
            }
            "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-right-radius"
            | "border-bottom-left-radius" => {
                let at = ["top-left", "top-right", "bottom-right", "bottom-left"];
                let at = at.iter().position(|c| name.contains(c)).unwrap_or(0);
                own.radius[at] = one(first).unwrap_or(own.radius[at]);
            }
            "border" => border(own, &[0, 1, 2, 3], &parts, units, text.color),
            "border-width" | "border-style" | "border-color" => {
                let at = |i: usize| parts[[0, 1, 2, 3][i].min(parts.len() - 1)];
                for i in 0..4 {
                    let part = match (i, parts.len()) {
                        (2, 2) => parts[0],
                        (3, 2 | 3) => parts[1],
                        _ => at(i),
                    };
                    border_part(own, i, &name[7..], part, units, text.color);
                }
            }
            "border-collapse" => text.collapses = word == "collapse",
            "border-spacing" => {
                let all: Vec<f32> = parts.iter().filter_map(|w| one(&w[0])?.against(0.0)).collect();
                if let [a, rest @ ..] = &all[..] {
                    text.spacing = (*a, *rest.first().unwrap_or(a));
                }
            }
            _ if name.starts_with("border-") => {
                let mut rest = name[7..].split('-');
                let Some(at) = rest.next().and_then(side) else { return doubts.unknown(name) };
                match rest.next() {
                    None => border(own, &[at], &parts, units, text.color),
                    Some(kind) => border_part(own, at, kind, parts[0], units, text.color),
                }
            }
            _ if name.starts_with("margin-") || name.starts_with("padding-") => {
                let suffix = name.split_once('-').map_or("", |(_, s)| s);
                let at = match suffix {
                    "block-start" => Some(0),
                    "inline-end" => Some(1),
                    "block-end" => Some(2),
                    "inline-start" => Some(3),
                    s => side(s),
                };
                if let (Some(at), Some(l)) = (at, one(first)) {
                    if name.starts_with('m') {
                        own.margin[at] = l;
                    } else if l != Length::Auto {
                        own.padding[at] = l;
                    }
                }
            }
            "background" => {
                own.background = 0;
                for part in value.iter().filter(|t| **t != Tok::Space) {
                    if let Some(c) = paint(part, text.color) {
                        own.background = c;
                    } else if matches!(part, Tok::Url(_) | Tok::Func(..)) {
                        doubts.add(name, "picture");
                    }
                }
            }
            "background-color" => own.background = paint(first, text.color).unwrap_or(own.background),
            "background-image" if word != "none" => doubts.add(name, "picture"),
            "color" => text.color = paint(first, around.inherited.color).unwrap_or(text.color),
            "opacity" => {
                own.opacity = match first {
                    Tok::Num(n) => n.clamp(0.0, 1.0),
                    Tok::Percent(p) => (p / 100.0).clamp(0.0, 1.0),
                    _ => own.opacity,
                }
            }
            "box-shadow" if word == "none" => own.shadow = None,
            "box-shadow" => match shadow(value, units, text.color) {
                Some(shadow) => own.shadow = Some(shadow),
                None => doubts.add(name, "kind"),
            },
            "font" => self.font(value, around, units),
            "font-size" => {
                if let Some(size) = font_size(first, around.inherited.font_size, units) {
                    text.font_size = size;
                }
            }
            "font-family" => text.families = Arc::new(families(value)),
            "font-weight" => text.weight = weight(first, around.inherited.weight).unwrap_or(text.weight),
            "font-style" => text.is_italic = matches!(word.as_str(), "italic" | "oblique"),
            "font-variant" | "font-variant-caps" => text.is_small_caps = word == "small-caps",
            "line-height" => text.line_height = line_height(first, units).unwrap_or(text.line_height),
            "text-align" => text.align = align(&word).unwrap_or(text.align),
            "text-indent" => text.indent = one(first).unwrap_or(text.indent),
            "letter-spacing" | "word-spacing" => {
                let px = if word == "normal" { Some(0.0) } else { one(first).and_then(|l| l.against(0.0)) };
                let to =
                    if name.starts_with('l') { &mut text.letter_spacing } else { &mut text.word_spacing };
                *to = px.unwrap_or(*to);
            }
            "text-transform" => {
                text.case = match word.as_str() {
                    "uppercase" => Case::Upper,
                    "lowercase" => Case::Lower,
                    "capitalize" => Case::Capital,
                    _ => Case::AsIs,
                }
            }
            "text-decoration" | "text-decoration-line" => {
                let mut lines = Lines { style: LineStyle::Solid, ..Lines::default() };
                for part in value {
                    let word = part.ident().unwrap_or_default();
                    match word.as_str() {
                        "underline" => lines.under = true,
                        "overline" => lines.over = true,
                        "line-through" => lines.through = true,
                        "dotted" => lines.style = LineStyle::Dotted,
                        "dashed" | "wavy" => lines.style = LineStyle::Dashed,
                        "double" => lines.style = LineStyle::Double,
                        _ => lines.color = paint(part, text.color).or(lines.color),
                    }
                }
                own.lines = lines;
            }
            "text-decoration-color" => own.lines.color = paint(first, text.color),
            "text-decoration-style" => own.lines.style = line_style(&word).unwrap_or(own.lines.style),
            "white-space" => text.white = white(&word).unwrap_or(text.white),
            "vertical-align" => {
                own.vertical = match word.as_str() {
                    "baseline" => Vertical::Baseline,
                    "sub" => Vertical::Sub,
                    "super" => Vertical::Super,
                    "top" => Vertical::Top,
                    "middle" => Vertical::Middle,
                    "bottom" => Vertical::Bottom,
                    "text-top" => Vertical::TextTop,
                    "text-bottom" => Vertical::TextBottom,
                    _ => match one(first).and_then(|l| l.against(text.font_size * 1.2)) {
                        Some(px) => Vertical::Raised(px),
                        None => own.vertical,
                    },
                }
            }
            "overflow" | "overflow-x" | "overflow-y" => {
                let clips = |w: &str| matches!(w, "hidden" | "clip" | "auto" | "scroll");
                let second = parts.get(1).and_then(|w| w[0].ident()).unwrap_or_else(|| word.clone());
                if name != "overflow-y" {
                    own.clips.0 = clips(&word);
                }
                if name != "overflow-x" {
                    own.clips.1 = clips(if name == "overflow" { &second } else { &word });
                }
                // A box that scrolls by itself needs fingers of its own.
                if matches!(word.as_str(), "auto" | "scroll") {
                    doubts.scrolls();
                }
            }
            "text-overflow" => own.has_ellipsis = word == "ellipsis",
            "visibility" => text.is_visible = word == "visible",
            "list-style-type" => match mark(&word) {
                Some(mark) => text.mark = mark,
                None => doubts.add(name, &word),
            },
            "list-style-position" => text.is_mark_inside = word == "inside",
            "list-style" => {
                for part in &parts {
                    match (&part[0], part[0].ident().unwrap_or_default().as_str()) {
                        (_, "inside") => text.is_mark_inside = true,
                        (_, "outside") => text.is_mark_inside = false,
                        (Tok::Url(_), _) => doubts.add(name, "picture"),
                        (_, word) => match mark(word) {
                            Some(mark) => text.mark = mark,
                            None => doubts.add(name, word),
                        },
                    }
                }
            }
            "list-style-image" if word != "none" => doubts.add(name, "picture"),
            "caption-side" => text.is_caption_below = word == "bottom",
            "table-layout" => own.is_fixed_table = word == "fixed",
            "direction" => text.is_rtl = word == "rtl",
            "overflow-wrap" | "word-wrap" => {
                text.breaks_words = matches!(word.as_str(), "break-word" | "anywhere")
            }
            "word-break" => {
                text.breaks_all = word == "break-all";
                text.breaks_words |= word == "break-word";
            }
            "content" => {
                own.content = match first {
                    Tok::Ident(_) => None,
                    _ => {
                        let mut out = String::new();
                        for t in value {
                            match t {
                                Tok::Str(text) => out.push_str(text),
                                Tok::Space => {}
                                _ => return doubts.add(name, "kind"),
                            }
                        }
                        Some(out)
                    }
                }
            }
            "flex-direction" | "flex-flow" => {
                for part in &parts {
                    match part[0].ident().unwrap_or_default().as_str() {
                        "row" => (own.is_column, own.is_reverse) = (false, false),
                        "row-reverse" => (own.is_column, own.is_reverse) = (false, true),
                        "column" => (own.is_column, own.is_reverse) = (true, false),
                        "column-reverse" => (own.is_column, own.is_reverse) = (true, true),
                        "wrap" => own.wraps = true,
                        "nowrap" => own.wraps = false,
                        _ => {}
                    }
                }
            }
            "flex-wrap" => own.wraps = word.starts_with("wrap"),
            "flex-grow" | "flex-shrink" | "order" => {
                if let Tok::Num(n) = first {
                    match name {
                        "flex-grow" => own.grow = *n,
                        "flex-shrink" => own.shrink = *n,
                        _ => own.order = *n as i32,
                    }
                }
            }
            "flex-basis" => own.basis = one(first).unwrap_or(Length::Auto),
            "flex" => flex(own, &word, &parts, units),
            "gap" | "grid-gap" => {
                if let Some(row) = one(first) {
                    let column = parts.get(1).and_then(|w| one(&w[0])).unwrap_or(row);
                    own.gap = (row, column);
                }
            }
            "row-gap" => own.gap.0 = one(first).unwrap_or(own.gap.0),
            "column-gap" => own.gap.1 = one(first).unwrap_or(own.gap.1),
            "align-items" => own.align_items = place(&parts),
            "align-self" => own.align_self = place(&parts),
            "align-content" => own.align_content = place(&parts),
            "justify-content" => own.justify = place(&parts),
            _ => doubts.property(name, &word),
        }
    }

    fn font(&mut self, value: &[Tok], around: &Style, units: &Units) {
        let text = &mut self.inherited;
        let parts = words(value);
        // The size comes after all other words, and the families are after the size.
        let is_size = |w: &&[Tok]| {
            !matches!(w[0], Tok::Num(_)) && font_size(&w[0], around.inherited.font_size, units).is_some()
        };
        let Some(at) = parts.iter().position(is_size) else { return };
        (text.is_italic, text.weight, text.is_small_caps) = (false, 400, false);
        text.line_height = LineHeight::Normal;
        for part in &parts[..at] {
            match part[0].ident().unwrap_or_default().as_str() {
                "italic" | "oblique" => text.is_italic = true,
                "small-caps" => text.is_small_caps = true,
                _ => text.weight = weight(&part[0], around.inherited.weight).unwrap_or(text.weight),
            }
        }
        text.font_size =
            font_size(&parts[at][0], around.inherited.font_size, units).unwrap_or(text.font_size);
        let units = Units { em: text.font_size, ..*units };
        let mut rest = &parts[at + 1..];
        if let [_, Tok::Delim('/'), height] = parts[at] {
            text.line_height = line_height(height, &units).unwrap_or(text.line_height);
        } else if let [[Tok::Delim('/')], height, after @ ..] = rest {
            text.line_height = line_height(&height[0], &units).unwrap_or(text.line_height);
            rest = after;
        }
        let list: Vec<Tok> = rest.join(&Tok::Space);
        if !list.is_empty() {
            text.families = Arc::new(families(&list));
        }
    }

    /// Takes the value of a property from another style.
    fn copy(&mut self, name: &str, from: &Style, doubts: &mut Doubts) {
        let (a, b) = (&mut self.inherited, &from.inherited);
        let (own, other) = (&mut self.own, &from.own);
        match name {
            "color" => a.color = b.color,
            "font-size" => a.font_size = b.font_size,
            "font-family" => a.families = b.families.clone(),
            "font-weight" => a.weight = b.weight,
            "font-style" => a.is_italic = b.is_italic,
            "line-height" => a.line_height = b.line_height,
            "font" => {
                (a.font_size, a.weight, a.is_italic) = (b.font_size, b.weight, b.is_italic);
                (a.families, a.line_height) = (b.families.clone(), b.line_height);
            }
            "text-align" => a.align = b.align,
            "text-indent" => a.indent = b.indent,
            "letter-spacing" => a.letter_spacing = b.letter_spacing,
            "word-spacing" => a.word_spacing = b.word_spacing,
            "text-transform" => a.case = b.case,
            "white-space" => a.white = b.white,
            "visibility" => a.is_visible = b.is_visible,
            "list-style" | "list-style-type" => a.mark = b.mark,
            "vertical-align" => own.vertical = other.vertical,
            "background" | "background-color" => own.background = other.background,
            "text-decoration" => own.lines = other.lines,
            "width" => own.width = other.width,
            "height" => own.height = other.height,
            "max-width" => own.most.0 = other.most.0,
            "max-height" => own.most.1 = other.most.1,
            "min-width" => own.least.0 = other.least.0,
            "min-height" => own.least.1 = other.least.1,
            "margin" => own.margin = other.margin,
            "padding" => own.padding = other.padding,
            "display" => own.display = other.display,
            "position" => own.position = other.position,
            "box-sizing" => own.is_border_box = other.is_border_box,
            "opacity" => own.opacity = other.opacity,
            "overflow" => own.clips = other.clips,
            "border-radius" => own.radius = other.radius,
            "box-shadow" => own.shadow = other.shadow,
            "border" => {
                (own.border, own.border_style, own.border_color) =
                    (other.border, other.border_style, other.border_color);
            }
            _ => doubts.property(name, "inherit"),
        }
    }
}
