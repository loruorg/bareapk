//! The cascade: which of all declarations counts for each element. Also notes what this engine cannot show right.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::css::{Declaration, Medium, Rule, Sheet, Tok, declarations, tokens, trim};
use super::dom::{Document, Id};
use super::select::Part;
use super::style::{Align, Display, Inherited, LineHeight, Mark, Style};
use super::values::{Units, old_colour};

const OWN_SHEET: &str = include_str!("ua.css");

/// What a page wants and this engine does not have. A page with doubts belongs into a browser.
#[derive(Default, Debug)]
pub struct Doubts {
    pub reasons: BTreeSet<String>,
    /// A box may scroll by itself. That only matters when its content is larger.
    pub may_scroll: bool,
}

impl Doubts {
    pub fn add(&mut self, name: &str, value: &str) {
        self.reasons.insert(format!("{name}: {value}"));
    }

    pub fn scrolls(&mut self) {
        self.may_scroll = true;
    }

    pub fn unknown(&mut self, name: &str) {
        self.reasons.insert(name.to_owned());
    }

    /// Notes a property that nothing has taken, unless it does not change what a still page looks like.
    pub fn property(&mut self, name: &str, value: &str) {
        const HARMLESS: [&str; 44] = [
            "accent-color",
            "appearance",
            "backface-visibility",
            "break-after",
            "break-before",
            "break-inside",
            "caret-color",
            "clear",
            "color-scheme",
            "contain",
            "contain-intrinsic-size",
            "content-visibility",
            "cursor",
            "empty-cells",
            "fill",
            "font-display",
            "font-feature-settings",
            "font-kerning",
            "font-optical-sizing",
            "font-smoothing",
            "font-stretch",
            "font-synthesis",
            "font-variant-ligatures",
            "font-variant-numeric",
            "hyphens",
            "image-rendering",
            "isolation",
            "orphans",
            "outline",
            "outline-color",
            "outline-offset",
            "outline-style",
            "outline-width",
            "page-break-after",
            "page-break-before",
            "page-break-inside",
            "pointer-events",
            "quotes",
            "resize",
            "tab-size",
            "text-rendering",
            "text-size-adjust",
            "touch-action",
            "zoom",
        ];
        const STARTS: [&str; 12] = [
            "-moz-",
            "-ms-",
            "-o-",
            "-khtml-",
            "transition",
            "scroll-",
            "scrollbar-",
            "overscroll-",
            "will-change",
            "user-",
            "speak",
            "background-",
        ];
        // The name of a browser before a property that this engine knows changes nothing.
        let plain = name.strip_prefix("-webkit-").unwrap_or(name);
        let is_off = matches!(value, "none" | "normal" | "auto" | "initial" | "0");
        let is_harmless = HARMLESS.contains(&plain)
            || HARMLESS.contains(&name)
            || STARTS.iter().any(|s| name.starts_with(s) || plain.starts_with(s))
            || matches!(
                plain,
                "font-smoothing" | "tap-highlight-color" | "text-decoration-skip-ink" | "z-index"
            )
            || plain.starts_with("text-decoration-")
            || plain.starts_with("text-underline-")
            || plain == "widows"
            || plain == "src"
            || plain == "touch-callout"
            || plain == "margin-collapse";
        if !is_harmless && !is_off {
            self.add(name, value);
        }
    }
}

/// Where a declaration comes from, the weakest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Engine,
    Attribute,
    Page,
    Element,
    ImportantPage,
    ImportantElement,
}

/// All rules of a page, sorted by a name that an element must have.
pub struct Rules {
    rules: Vec<(Level, Rule)>,
    by_key: HashMap<(char, String), Vec<usize>>,
    for_all: Vec<usize>,
}

impl Rules {
    pub fn new(sheets: Vec<Sheet>, medium: &Medium) -> Rules {
        let mut out = Rules { rules: Vec::new(), by_key: HashMap::new(), for_all: Vec::new() };
        let own = Sheet::parse(OWN_SHEET, medium);
        let own = own.rules.into_iter().map(|r| (Level::Engine, r));
        let page = sheets.into_iter().flat_map(|s| s.rules).map(|r| (Level::Page, r));
        for (level, rule) in own.chain(page) {
            let at = out.rules.len();
            match rule.selector.key() {
                Some((kind, name)) => out.by_key.entry((kind, name.to_owned())).or_default().push(at),
                None => out.for_all.push(at),
            }
            out.rules.push((level, rule));
        }
        out
    }

    /// The rules that an element or a part of it fits, in the order of the sheets.
    fn matching(&self, d: &Document, id: Id, part: Option<Part>) -> Vec<usize> {
        let Some(e) = d.element(id) else { return Vec::new() };
        let mut found: Vec<usize> = self.for_all.clone();
        let mut add = |kind: char, name: &str| {
            if let Some(rules) = self.by_key.get(&(kind, name.to_owned())) {
                found.extend(rules);
            }
        };
        add('t', &e.name.to_ascii_lowercase());
        if let Some(name) = e.attribute("id") {
            add('#', name);
        }
        for class in e.attribute("class").unwrap_or_default().split_ascii_whitespace() {
            add('.', class);
        }
        found.sort_unstable();
        found.dedup();
        found.retain(|at| {
            let selector = &self.rules[*at].1.selector;
            selector.part == part && selector.matches(d, id)
        });
        found
    }
}

/// What styles are computed with.
pub struct Cascade<'a> {
    pub document: &'a Document,
    pub rules: &'a Rules,
    pub medium: Medium,
    /// Size of the letters of the root, once it is known.
    pub rem: f32,
    pub least_font_size: f32,
    pub fixed_font_size: f32,
    pub doubts: Doubts,
}

impl Cascade<'_> {
    /// The style of an element inside of one with the style `around`.
    pub fn element(&mut self, id: Id, around: &Style) -> Style {
        let hints = attribute_hints(self.document, id);
        let own = self.document.attribute(id, "style").map(|t| declarations(&tokens(t))).unwrap_or_default();
        let rules = self.rules.matching(self.document, id, None);
        let is_table = self.document.name(id) == "table";
        self.compute(around, &rules, &hints, &own, is_table)
    }

    /// The style of `::before` or `::after`. None if there is no such part.
    pub fn part(&mut self, id: Id, part: Part, of: &Style) -> Option<Style> {
        let rules = self.rules.matching(self.document, id, Some(part));
        if rules.is_empty() {
            return None;
        }
        let style = self.compute(of, &rules, &[], &[], false);
        style.own.content.is_some().then_some(style)
    }

    /// Notes rules for parts of elements that this engine draws in one way only.
    pub fn note_parts(&mut self, id: Id) {
        for at in self.rules.matching(self.document, id, Some(Part::Marker)) {
            if self.rules.rules[at].0 != Level::Engine {
                self.doubts.add("::marker", "style");
            }
        }
    }

    fn compute(
        &mut self,
        around: &Style,
        rules: &[usize],
        hints: &[Declaration],
        element: &[Declaration],
        is_table: bool,
    ) -> Style {
        type Weight = (Level, (u32, u32, u32), usize);
        let mut all: Vec<(Weight, &Declaration)> = Vec::new();
        let table = self.rules;
        for at in rules {
            let (level, rule) = &table.rules[*at];
            for d in rule.declarations.iter() {
                let level =
                    if d.is_important && *level == Level::Page { Level::ImportantPage } else { *level };
                all.push(((level, rule.selector.weight, *at), d));
            }
        }
        all.extend(hints.iter().map(|d| ((Level::Attribute, (0, 0, 0), 0), d)));
        for d in element {
            let level = if d.is_important { Level::ImportantElement } else { Level::Element };
            all.push(((level, (0, 0, 0), 0), d));
        }
        all.sort_by_key(|(weight, _)| *weight);

        let mut style = around.inside();
        if self.document.is_quirky && is_table {
            // Letters in tables of old pages do not follow those around the table.
            let first = Style::first(self.rem, "sans-serif", 0xff00_0000).inherited;
            let i = &mut style.inherited;
            (i.font_size, i.weight, i.is_italic) = (first.font_size, first.weight, first.is_italic);
            (i.line_height, i.white, i.align) = (first.line_height, first.white, first.align);
        }
        let own_variables: Vec<_> = all.iter().filter(|(_, d)| d.name.starts_with("--")).collect();
        if !own_variables.is_empty() {
            let variables = Arc::make_mut(&mut style.inherited.variables);
            for (_, d) in own_variables {
                variables.insert(d.name.clone(), d.value.clone());
            }
        }
        let variables = style.inherited.variables.clone();
        let mut units = Units {
            em: around.inherited.font_size,
            rem: self.rem,
            width: self.medium.width,
            height: self.medium.height,
        };
        let base = around.inherited.font_size;
        // The size of the letters first, because other lengths count from it.
        let is_first = |name: &str| matches!(name, "font-size" | "font" | "font-family");
        for first in [true, false] {
            for (_, d) in all.iter().filter(|(_, d)| is_first(&d.name) == first && !d.name.starts_with("--"))
            {
                let filled;
                let value = if has_variable(&d.value) {
                    let Some(value) = fill(&d.value, &variables, 0) else { continue };
                    filled = value;
                    &filled
                } else {
                    &d.value
                };
                style.apply(&d.name, value, around, &units, &mut self.doubts);
            }
            if first {
                self.font_size(&mut style, around, base, all.iter().any(|(_, d)| is_first(&d.name)));
                units.em = style.inherited.font_size;
            }
        }
        finish(&mut style, around);
        style
    }

    /// Letters of one width are smaller when the page names no size, as in all browsers.
    fn font_size(&mut self, style: &mut Style, around: &Style, base: f32, is_named: bool) {
        let is_fixed =
            |i: &Inherited| i.families.len() == 1 && i.families[0].eq_ignore_ascii_case("monospace");
        let (was, is) = (is_fixed(&around.inherited), is_fixed(&style.inherited));
        let ratio = self.fixed_font_size / 16.0;
        if was != is && is_named && style.inherited.font_size == base {
            style.inherited.font_size *= if is { ratio } else { 1.0 / ratio };
        }
        if style.inherited.font_size > 0.0 {
            style.inherited.font_size = style.inherited.font_size.max(self.least_font_size);
        }
    }
}

/// Settles values that depend on each other.
fn finish(style: &mut Style, around: &Style) {
    let own = &mut style.own;
    if style.inherited.align == Align::HeaderCell {
        style.inherited.align = match around.inherited.align {
            Align::Start => Align::Center,
            other => other,
        };
    }
    // Something that floats above the others, or lies in a flexible box, is always a box of its own.
    let is_item = matches!(around.own.display, Display::Flex | Display::InlineFlex);
    if own.position == super::style::Position::Absolute || is_item {
        own.display = match own.display {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineTable => Display::Table,
            other => other,
        };
    }
}

fn has_variable(value: &[Tok]) -> bool {
    value.iter().any(|t| match t {
        Tok::Func(name, inner) => name == "var" || has_variable(inner),
        Tok::Round(inner) => has_variable(inner),
        _ => false,
    })
}

/// Puts the values of variables in. None if one has no value.
fn fill(value: &[Tok], variables: &HashMap<String, Vec<Tok>>, depth: usize) -> Option<Vec<Tok>> {
    /// Variables that need each other would go on for ever.
    const DEEPEST: usize = 16;
    if depth > DEEPEST {
        return None;
    }
    let mut out = Vec::new();
    for t in value {
        match t {
            Tok::Func(name, inner) if name == "var" => {
                let (name, other) = match inner.iter().position(|t| *t == Tok::Comma) {
                    Some(at) => (&inner[..at], Some(&inner[at + 1..])),
                    None => (&inner[..], None),
                };
                let [Tok::Ident(name)] = trim(name) else { return None };
                let known = variables.get(name).and_then(|v| fill(v, variables, depth + 1));
                let found = match (known, other) {
                    (Some(known), _) => known,
                    (None, Some(other)) => fill(trim(other), variables, depth + 1)?,
                    (None, None) => return None,
                };
                out.extend(found);
            }
            Tok::Func(name, inner) => out.push(Tok::Func(name.clone(), fill(inner, variables, depth + 1)?)),
            Tok::Round(inner) => out.push(Tok::Round(fill(inner, variables, depth + 1)?)),
            t => out.push(t.clone()),
        }
    }
    Some(out)
}

/// Attributes from the time before style sheets, as declarations.
fn attribute_hints(d: &Document, id: Id) -> Vec<Declaration> {
    let mut out = Vec::new();
    let Some(e) = d.element(id).filter(|e| e.is_html) else { return out };
    let name = &*e.name;
    let mut add = |name: &str, value: Vec<Tok>| {
        out.push(Declaration { name: name.into(), value, is_important: false });
    };
    let word = |text: &str| vec![Tok::Ident(text.to_ascii_lowercase())];
    let px = |n: f32| vec![Tok::Dim(n, "px".into())];
    let size = |text: &str| -> Option<Vec<Tok>> {
        let text = text.trim();
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
        let n: f32 = text[..end].parse().ok()?;
        Some(if text[end..].starts_with('%') { vec![Tok::Percent(n)] } else { px(n) })
    };
    let paint = |text: &str| old_colour(text).map(|c| vec![Tok::Hash(format!("{:06x}", c & 0xff_ffff))]);
    let has = |attribute: &str| e.attribute(attribute);
    if let Some(dir @ ("rtl" | "ltr")) = has("dir").map(str::to_ascii_lowercase).as_deref() {
        add("direction", word(dir));
    }
    if let Some(color) = has("bgcolor").and_then(paint) {
        add("background-color", color);
    }
    let is_table_part =
        matches!(name, "table" | "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" | "col" | "colgroup");
    let is_sized = is_table_part || matches!(name, "img" | "hr" | "iframe" | "video" | "canvas");
    if is_sized {
        for side in ["width", "height"] {
            if let Some(size) = has(side).and_then(size) {
                add(side, size);
            }
        }
    }
    if let Some(align) = has("align").map(str::to_ascii_lowercase) {
        match (name, align.as_str()) {
            ("table", "center") | ("hr", "center") => add("margin-inline", word("auto")),
            ("table" | "hr", "right") => add("margin-left", word("auto")),
            ("img", "middle" | "top" | "bottom") => add("vertical-align", word(&align)),
            ("table" | "img", "left" | "right") => add("float", word(&align)),
            ("hr", _) => {
                add("margin-left", px(0.0));
                add("margin-right", word("auto"));
            }
            ("div", "center" | "left" | "right") => add("text-align", word(&format!("-webkit-{align}"))),
            (_, "center" | "middle") => {
                add("text-align", word(if is_table_part { "-webkit-center" } else { "center" }))
            }
            (_, "left" | "right" | "justify") => add("text-align", word(&align)),
            _ => {}
        }
    }
    if let Some(align) = has("valign").filter(|_| is_table_part) {
        add("vertical-align", word(align));
    }
    match name {
        "body" => {
            if let Some(color) = has("text").and_then(paint) {
                add("color", color);
            }
            if has("background").is_some() {
                add("background-image", vec![Tok::Url(String::new())]);
            }
        }
        "font" => {
            if let Some(color) = has("color").and_then(paint) {
                add("color", color);
            }
            if let Some(face) = has("face") {
                add("font-family", tokens(face));
            }
            if let Some(text) = has("size") {
                const SIZES: [&str; 7] =
                    ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
                let text = text.trim();
                let step: Option<i32> = text.trim_start_matches('+').parse().ok();
                let is_relative = text.starts_with(['+', '-']);
                if let Some(step) = step {
                    let at = if is_relative { 3 + step } else { step };
                    add("font-size", word(SIZES[at.clamp(1, 7) as usize - 1]));
                }
            }
        }
        "table" => {
            if let Some(text) = has("border") {
                let width = text.trim().parse().unwrap_or(1.0);
                add("border-width", px(width));
                add("border-style", word(if width > 0.0 { "outset" } else { "none" }));
                add("border-color", word("gray"));
            }
            if let Some(space) = has("cellspacing").and_then(size) {
                add("border-spacing", space);
            }
        }
        "td" | "th" => {
            let table = d.closest(id, "table");
            let of_table = |attribute: &str| table.and_then(|t| d.attribute(t, attribute));
            if let Some(space) = of_table("cellpadding").and_then(size) {
                add("padding", space);
            }
            if of_table("border").is_some_and(|b| b.trim() != "0") {
                add(
                    "border",
                    vec![
                        Tok::Dim(1.0, "px".into()),
                        Tok::Space,
                        Tok::Ident("inset".into()),
                        Tok::Space,
                        Tok::Ident("gray".into()),
                    ],
                );
            }
            if has("nowrap").is_some() {
                add("white-space", word("nowrap"));
            }
        }
        "ol" | "ul" | "li" => {
            let kind = match has("type") {
                Some("1") => Some("decimal"),
                Some("a") => Some("lower-alpha"),
                Some("A") => Some("upper-alpha"),
                Some("i") => Some("lower-roman"),
                Some("I") => Some("upper-roman"),
                Some(kind @ ("disc" | "circle" | "square")) => Some(kind),
                _ => None,
            };
            if let Some(kind) = kind {
                add("list-style-type", word(kind));
            }
        }
        "hr" => {
            if let Some(color) = has("color").and_then(paint) {
                add("border-color", color.clone());
                add("background-color", color);
            }
            if has("noshade").is_some() {
                add("border-style", word("solid"));
            }
            if let Some(Tok::Dim(n, _)) = has("size").and_then(size).and_then(|v| v.first().cloned()) {
                add("height", px((n - 2.0).max(0.0)));
            }
        }
        _ => {}
    }
    out
}

/// The text of a mark or a number before a list item.
pub fn mark_text(mark: Mark, number: i32) -> String {
    let letters = |first: u8| {
        let (mut n, mut out) = (number, Vec::new());
        while n > 0 {
            out.push(first + ((n - 1) % 26) as u8);
            n = (n - 1) / 26;
        }
        out.reverse();
        String::from_utf8(out).unwrap_or_default()
    };
    let roman = || {
        const PARTS: [(i32, &str); 13] = [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ];
        let (mut n, mut out) = (number, String::new());
        for (value, text) in PARTS {
            while n >= value {
                out.push_str(text);
                n -= value;
            }
        }
        out
    };
    let is_countable = number > 0 && number < 4000;
    match mark {
        Mark::None => String::new(),
        Mark::Disc => "•".into(),
        Mark::Circle => "◦".into(),
        Mark::Square => "▪".into(),
        Mark::Closed => "▸".into(),
        Mark::Open => "▾".into(),
        Mark::DecimalZero => format!("{number:02}. "),
        Mark::LowerAlpha if is_countable => letters(b'a') + ". ",
        Mark::UpperAlpha if is_countable => letters(b'A') + ". ",
        Mark::LowerRoman if is_countable => roman() + ". ",
        Mark::UpperRoman if is_countable => roman().to_ascii_uppercase() + ". ",
        _ => format!("{number}. "),
    }
}

/// The height of a line in pixels, or None for the one that the font wants.
pub fn line_height(style: &Style) -> Option<f32> {
    match style.inherited.line_height {
        LineHeight::Normal => None,
        LineHeight::Times(n) => Some(n * style.inherited.font_size),
        LineHeight::Px(px) => Some(px),
    }
}

#[cfg(test)]
mod tests {
    use super::super::style::LineStyle;
    use super::super::values::Length;
    use super::*;

    const PHONE: Medium = Medium { width: 412.0, height: 800.0, density: 2.0, is_dark: false };

    /// The styles of all elements with an id, and the doubts.
    fn styles(html: &str, css: &str) -> (HashMap<String, Style>, Doubts) {
        let d = Document::parse(html);
        let rules = Rules::new(vec![Sheet::parse(css, &PHONE)], &PHONE);
        let mut c = Cascade {
            document: &d,
            rules: &rules,
            medium: PHONE,
            rem: 16.0,
            least_font_size: 0.0,
            fixed_font_size: 13.0,
            doubts: Doubts::default(),
        };
        let mut found = HashMap::new();
        let mut stack = vec![(Document::ROOT, Style::first(16.0, "sans-serif", 0xff00_0000))];
        while let Some((id, around)) = stack.pop() {
            let style = if d.element(id).is_some() { c.element(id, &around) } else { around };
            if let Some(name) = d.attribute(id, "id") {
                found.insert(name.to_owned(), style.clone());
            }
            stack.extend(d.nodes[id].children.iter().map(|c| (*c, style.clone())));
        }
        (found, c.doubts)
    }

    #[test]
    fn stronger_rules_win() {
        let (s, _) = styles(
            "<p id=a class=x style='color: #010101'>1<p id=b class=x>2<p id=c>3<b id=d style='color:inherit'>4",
            "p { color: #020202 } .x { color: #030303 !important } p { color: #040404 } b { color: red }",
        );
        assert_eq!(s["a"].inherited.color, 0xff03_0303);
        assert_eq!(s["b"].inherited.color, 0xff03_0303);
        assert_eq!(s["c"].inherited.color, 0xff04_0404);
        assert_eq!(s["d"].inherited.color, 0xff04_0404);
    }

    #[test]
    fn sizes_and_shorthands() {
        let (s, _) = styles(
            "<h1 id=h>1</h1><pre id=p>2</pre><div id=d><i id=i>3",
            "#d { font: italic bold 20px/1.5 'My Font', serif; margin: 1em auto 5px; border: 2px dashed; padding: 10% }
             #i { font-size: 50%; padding-left: 1em; border-left: thick double #00f }",
        );
        assert_eq!((s["h"].inherited.font_size, s["h"].inherited.weight), (32.0, 700));
        assert_eq!(s["p"].inherited.font_size, 13.0);
        let d = &s["d"];
        assert_eq!((d.inherited.font_size, d.inherited.weight, d.inherited.is_italic), (20.0, 700, true));
        assert_eq!(*d.inherited.families, ["My Font", "serif"]);
        assert_eq!(line_height(d), Some(30.0));
        assert_eq!(d.own.margin, [Length::Px(20.0), Length::Auto, Length::Px(5.0), Length::Auto]);
        assert_eq!((d.border(0), d.own.border_style[2]), (2.0, LineStyle::Dashed));
        let i = &s["i"];
        assert_eq!((i.inherited.font_size, i.own.padding[3]), (10.0, Length::Px(10.0)));
        assert_eq!((i.border(3), i.border(1), i.own.border_color[3]), (5.0, 0.0, Some(0xff00_00ff)));
    }

    #[test]
    fn variables_and_attributes() {
        let (s, _) = styles(
            "<table bgcolor=eeeeee width='50%'><tr><td id=t align=center valign=top><font id=f size=5 color=red>",
            ":root { --a: 3px; --b: var(--a) } #f { letter-spacing: var(--b); word-spacing: var(--none, 2px) }",
        );
        assert_eq!(s["t"].inherited.align, Align::CenterAll);
        let f = &s["f"].inherited;
        assert_eq!((f.color, f.font_size, f.letter_spacing, f.word_spacing), (0xffff_0000, 24.0, 3.0, 2.0));
    }

    #[test]
    fn doubts_are_about_what_counts() {
        let css = "p { cursor: pointer; -webkit-tap-highlight-color: red; transition: all 1s } \
                   .unused { transform: rotate(3deg) }";
        assert!(styles("<p>1", css).1.reasons.is_empty());
        let doubts = styles("<p style='transform: rotate(3deg); position: fixed'>1", "").1;
        assert_eq!(doubts.reasons.iter().collect::<Vec<_>>(), ["position: fixed", "transform: "]);
    }

    #[test]
    fn marks() {
        let all =
            [(Mark::LowerAlpha, 28), (Mark::UpperRoman, 1994), (Mark::Decimal, -3), (Mark::LowerRoman, 0)];
        assert_eq!(all.map(|(m, n)| mark_text(m, n)), ["ab. ", "MCMXCIV. ", "-3. ", "0. "]);
    }
}
