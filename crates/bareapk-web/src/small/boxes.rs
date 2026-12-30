//! From elements to boxes: what is a block, a line of text, a table or a picture.

use std::collections::HashMap;
use std::sync::Arc;

use super::cascade::{Cascade, mark_text};
use super::dom::{Document, Id, Kind as NodeKind};
use super::fonts::Fonts;
use super::lines::{Around, Builder, Decoration, Frame, Paragraph};
use super::select::Part as Pseudo;
use super::style::{Display, Mark, Position, Style, Vertical};

pub type BoxId = usize;

/// A cell with its place in the table.
#[derive(Clone, Copy)]
pub struct Cell {
    pub id: BoxId,
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
}

#[derive(Default)]
pub struct Table {
    /// Boxes of the rows, with the background of each, from the head to the foot.
    pub rows: Vec<Row>,
    pub cells: Vec<Cell>,
    pub columns: usize,
    /// Widths that `col` elements name.
    pub widths: Vec<super::values::Length>,
    pub caption: Option<BoxId>,
}

pub struct Row {
    pub style: Arc<Style>,
    pub y: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Password,
    Button,
    /// Whether it is on.
    CheckBox(bool),
    Radio(bool),
}

impl FieldKind {
    /// None for something that cannot be on.
    pub fn checked(self) -> Option<bool> {
        match self {
            FieldKind::CheckBox(on) | FieldKind::Radio(on) => Some(on),
            _ => None,
        }
    }

    pub fn is_round(self) -> bool {
        matches!(self, FieldKind::Radio(_))
    }
}

/// What a person can type into or choose from.
pub struct Field {
    pub kind: FieldKind,
    /// What is in it, for fields with text.
    pub paragraph: Paragraph,
    pub is_hint: bool,
    pub is_multiline: bool,
}

pub enum Content {
    Blocks(Vec<BoxId>),
    Flex(Vec<BoxId>),
    Lines(Paragraph),
    Table(Table),
    /// Number of the picture in the page, or none for one that is missing.
    Picture(Option<usize>),
    Field(Field),
}

/// The mark of a list item.
pub struct Marker {
    pub kind: Mark,
    pub text: String,
}

/// A box, with its place after the layout. All sizes are pixels of the screen.
pub struct Box {
    pub style: Arc<Style>,
    pub node: Option<Id>,
    pub content: Content,
    pub marker: Option<Marker>,
    /// Boxes that lie above this one at places of their own.
    pub above: Vec<BoxId>,
    /// Corner of the border box, counted from the border box around it.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub border: [f32; 4],
    pub padding: [f32; 4],
    pub margin: [f32; 4],
    pub extremes: Option<(f32, f32)>,
}

impl Box {
    pub fn new(style: Arc<Style>, node: Option<Id>, content: Content) -> Box {
        Box {
            style,
            node,
            content,
            marker: None,
            above: Vec::new(),
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            border: [0.0; 4],
            padding: [0.0; 4],
            margin: [0.0; 4],
            extremes: None,
        }
    }

    /// Border and padding together at a side.
    pub fn edge(&self, side: usize) -> f32 {
        self.border[side] + self.padding[side]
    }
}

/// Makes the boxes of a document.
pub struct Maker<'a> {
    pub cascade: Cascade<'a>,
    pub fonts: &'a Fonts,
    pub boxes: Vec<Box>,
    /// Pictures by their address, as the page wrote it.
    pub pictures: &'a HashMap<String, usize>,
    /// The boxes that hold those with places of their own.
    holders: Vec<BoxId>,
    waiting: Vec<(BoxId, BoxId)>,
    depth: usize,
}

/// The children of a block while they are collected.
#[derive(Default)]
struct Children {
    blocks: Vec<BoxId>,
    line: Builder,
    /// Number for the next list item.
    count: i32,
}

/// An inline element that is open.
struct Open {
    around: Around,
    starts: usize,
    has_frame: bool,
}

/// Elements that need a browser when they are on a page.
const HEAVY: [&str; 13] = [
    "audio", "canvas", "embed", "frame", "frameset", "iframe", "marquee", "math", "meter", "object",
    "progress", "svg", "video",
];

impl<'a> Maker<'a> {
    pub fn new(cascade: Cascade<'a>, fonts: &'a Fonts, pictures: &'a HashMap<String, usize>) -> Self {
        Maker {
            cascade,
            fonts,
            boxes: Vec::new(),
            pictures,
            holders: Vec::new(),
            waiting: Vec::new(),
            depth: 0,
        }
    }

    fn document(&self) -> &'a Document {
        self.cascade.document
    }

    fn add(&mut self, new: Box) -> BoxId {
        self.boxes.push(new);
        self.boxes.len() - 1
    }

    /// The box of the root element. None for a document that shows nothing.
    pub fn root(&mut self, first: &Style) -> Option<BoxId> {
        let d = self.document();
        let html = d.nodes[Document::ROOT].children.iter().copied().find(|c| d.name(*c) == "html")?;
        // Rules can count sizes from the letters of the root, so those come first.
        let style = self.cascade.element(html, first);
        self.cascade.rem = style.inherited.font_size;
        let style = Arc::new(self.cascade.element(html, first));
        if style.own.display == Display::None {
            return None;
        }
        let id = self.add(Box::new(style.clone(), Some(html), Content::Blocks(Vec::new())));
        self.holders.push(id);
        let content = self.block_content(html, &style, &Arc::default());
        self.boxes[id].content = content;
        for (holder, above) in std::mem::take(&mut self.waiting) {
            self.boxes[holder].above.push(above);
        }
        Some(id)
    }

    /// What is inside of a block: other blocks, or lines.
    fn block_content(&mut self, node: Id, style: &Arc<Style>, decorations: &Arc<Vec<Decoration>>) -> Content {
        let mut children = Children { count: self.first_number(node), ..Children::default() };
        let decorations = self.decorate(style, decorations);
        let around = Around { style: style.clone(), node, shift: 0.0, edge: Vertical::Baseline, decorations };
        self.pseudo(node, Pseudo::Before, &around, &mut children);
        self.children(node, &around, &mut children);
        self.pseudo(node, Pseudo::After, &around, &mut children);
        if children.blocks.is_empty() {
            return Content::Lines(children.line.paragraph);
        }
        self.flush(&mut children, &around);
        Content::Blocks(children.blocks)
    }

    fn first_number(&self, node: Id) -> i32 {
        self.document().attribute(node, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1)
    }

    /// Ends a line that a block interrupts. The line becomes a block without an element.
    fn flush(&mut self, children: &mut Children, around: &Around) {
        let line = std::mem::take(&mut children.line);
        if line.paragraph.text.iter().all(|c| *c == 0x20) {
            return;
        }
        let mut style = around.style.inside();
        style.own.display = Display::Block;
        let new = Box::new(Arc::new(style), None, Content::Lines(line.paragraph));
        let id = self.add(new);
        children.blocks.push(id);
    }

    fn decorate(&self, style: &Arc<Style>, old: &Arc<Vec<Decoration>>) -> Arc<Vec<Decoration>> {
        let lines = style.own.lines;
        if lines.is_none() {
            return old.clone();
        }
        let mut all = (**old).clone();
        all.push(Decoration {
            lines,
            color: lines.color.unwrap_or(style.inherited.color),
            font: self.fonts.of(style),
        });
        Arc::new(all)
    }

    fn children(&mut self, node: Id, around: &Around, into: &mut Children) {
        let d = self.document();
        for child in &d.nodes[node].children {
            self.child(*child, around, into);
        }
    }

    fn child(&mut self, node: Id, around: &Around, into: &mut Children) {
        /// Only pages that want to do harm are deeper.
        const DEEPEST: usize = 200;
        if self.depth >= DEEPEST {
            return self.cascade.doubts.add("depth", "too many elements inside of each other");
        }
        self.depth += 1;
        self.element(node, around, into);
        self.depth -= 1;
    }

    fn element(&mut self, node: Id, around: &Around, into: &mut Children) {
        let d = self.document();
        match &d.nodes[node].kind {
            NodeKind::Text(text) => return into.line.text(text, around),
            NodeKind::Element(_) => {}
            _ => return,
        }
        let style = Arc::new(self.cascade.element(node, &around.style));
        let name = d.name(node);
        if style.own.display == Display::None {
            return;
        }
        if HEAVY.contains(&name) || d.element(node).is_some_and(|e| !e.is_html) {
            self.cascade.doubts.add("element", name);
            return;
        }
        // Only the first summary of a closed list of details is there.
        if name == "details"
            || d.nodes[node]
                .parent
                .is_some_and(|p| d.name(p) == "details" && d.attribute(p, "open").is_none())
        {
            let is_shown = name == "details" || name == "summary";
            if !is_shown {
                return;
            }
        }
        match name {
            "br" => return into.line.new_line(around),
            "wbr" => return into.line.text("\u{200b}", around),
            _ => {}
        }
        if style.own.position == Position::Absolute {
            let id = self.block(node, &style, &Arc::default(), 0);
            let holder = self.holders.last().copied().unwrap_or(0);
            if d.nodes[node].parent.is_some_and(|_| style.own.inset == [super::values::Length::Auto; 4]) {
                self.cascade.doubts.add("position", "absolute without a place");
            }
            self.waiting.push((holder, id));
            return;
        }
        let is_replaced = matches!(name, "img" | "input" | "select" | "textarea" | "button");
        match style.own.display {
            Display::Contents => self.children(node, &Around { style, ..around.clone() }, into),
            Display::Inline if !is_replaced => self.inline(node, style, around, into),
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineTable => {
                let id = self.block(node, &style, &Arc::default(), 0);
                let around = self.moved(&style, around);
                into.line.atom(id, &Around { node, ..around });
            }
            _ => {
                self.flush(into, around);
                let number = into.count;
                if style.own.display == Display::ListItem {
                    let own = d.attribute(node, "value").and_then(|v| v.trim().parse().ok());
                    into.count = own.unwrap_or(number) + 1;
                }
                let decorations = around.decorations.clone();
                let id = self.block(node, &style, &decorations, into.count - 1);
                into.blocks.push(id);
            }
        }
    }

    /// Where the letters of an inline element are, compared with those around it.
    fn moved(&self, style: &Arc<Style>, around: &Around) -> Around {
        let parent = &around.style;
        let size = parent.inherited.font_size * self.fonts.density;
        let px = |v: f32| v * self.fonts.density;
        let mut edge = around.edge;
        let shift = match style.own.vertical {
            Vertical::Baseline => 0.0,
            Vertical::Sub => (size / 5.0).floor() + px(1.0),
            Vertical::Super => -((size / 3.0).floor() + px(1.0)),
            Vertical::Raised(raise) => -px(raise),
            v @ (Vertical::Top | Vertical::Bottom) => {
                edge = v;
                0.0
            }
            Vertical::Middle | Vertical::TextTop | Vertical::TextBottom => {
                // It depends on the height of the box, which the layout knows.
                edge = style.own.vertical;
                0.0
            }
        };
        Around { style: style.clone(), shift: around.shift + shift, edge, ..around.clone() }
    }

    fn inline(&mut self, node: Id, style: Arc<Style>, around: &Around, into: &mut Children) {
        let mut inner = self.moved(&style, around);
        inner.node = node;
        inner.decorations = self.decorate(&style, &around.decorations);
        if style.own.position == Position::Relative {
            self.cascade.doubts.add("position", "relative in a line");
        }
        let open = self.open(&style, inner, &mut into.line);
        let blocks = into.blocks.len();
        self.pseudo(node, Pseudo::Before, &open.around, into);
        self.children(node, &open.around, into);
        self.pseudo(node, Pseudo::After, &open.around, into);
        if open.has_frame && into.blocks.len() != blocks {
            self.cascade.doubts.add("display", "blocks in an inline box with borders");
        } else {
            self.close(open, &mut into.line);
        }
    }

    fn side(&self, style: &Style, side: usize) -> f32 {
        let of = |l: super::values::Length| l.against(0.0).unwrap_or(0.0);
        (of(style.own.margin[side]) + of(style.own.padding[side]) + style.border(side)) * self.fonts.density
    }

    fn open(&self, style: &Arc<Style>, around: Around, line: &mut Builder) -> Open {
        line.before += self.side(style, 3);
        let has_border = (0..4).any(|s| style.border(s) > 0.0);
        let has_frame = has_border || style.own.background != 0;
        Open { around, starts: line.paragraph.text.len(), has_frame }
    }

    fn close(&self, open: Open, line: &mut Builder) {
        let end = line.paragraph.text.len();
        let Around { style, shift, .. } = open.around;
        if end == open.starts {
            line.before = 0.0;
            return;
        }
        line.close(self.side(&style, 1));
        if open.has_frame {
            line.paragraph.frames.push(Frame { range: open.starts..end, style, shift });
        }
    }

    /// `::before` and `::after`.
    fn pseudo(&mut self, node: Id, part: Pseudo, around: &Around, into: &mut Children) {
        let Some(style) = self.cascade.part(node, part, &around.style) else { return };
        let style = Arc::new(style);
        let text = style.own.content.clone().unwrap_or_default();
        match style.own.display {
            Display::None => {}
            Display::Inline if style.own.position == Position::Static => {
                let inner = self.moved(&style, around);
                let open = self.open(&style, inner, &mut into.line);
                into.line.text(&text, &open.around);
                self.close(open, &mut into.line);
            }
            Display::Block | Display::Table
                if text.trim().is_empty() && style.own.height == super::values::Length::Auto =>
            {
                // The usual way to end a line of floating boxes. It shows nothing.
                let has_look = style.own.background != 0 || (0..4).any(|s| style.border(s) > 0.0);
                if has_look {
                    self.cascade.doubts.add("::before", "box");
                }
            }
            _ => self.cascade.doubts.add("::before", "box"),
        }
    }

    /// Makes a box of its own for an element.
    fn block(
        &mut self,
        node: Id,
        style: &Arc<Style>,
        decorations: &Arc<Vec<Decoration>>,
        number: i32,
    ) -> BoxId {
        let d = self.document();
        let id = self.add(Box::new(style.clone(), Some(node), Content::Blocks(Vec::new())));
        let holds = style.own.position != Position::Static;
        if holds {
            self.holders.push(id);
        }
        self.cascade.note_parts(node);
        let content = match d.name(node) {
            "img" => self.picture(node),
            "input" | "select" | "textarea" => self.field(node, style),
            "button" if !matches!(style.own.display, Display::Flex | Display::InlineFlex) => {
                self.block_content(node, style, decorations)
            }
            _ => match style.own.display {
                Display::Flex | Display::InlineFlex => self.flex_content(node, style, decorations),
                Display::Table | Display::InlineTable => Content::Table(self.table(node, style, decorations)),
                Display::RowGroup
                | Display::HeaderGroup
                | Display::FooterGroup
                | Display::Row
                | Display::Cell
                | Display::Column
                | Display::Caption => {
                    self.cascade.doubts.add("display", "parts of a table alone");
                    Content::Blocks(Vec::new())
                }
                _ => self.block_content(node, style, decorations),
            },
        };
        if style.own.display == Display::ListItem && style.inherited.mark != Mark::None {
            let text = mark_text(style.inherited.mark, number);
            self.boxes[id].marker = Some(Marker { kind: style.inherited.mark, text });
        }
        self.boxes[id].content = content;
        if holds {
            self.holders.pop();
        }
        id
    }

    fn picture(&mut self, node: Id) -> Content {
        let d = self.document();
        if d.attribute(node, "srcset").is_some() && d.attribute(node, "src").is_none() {
            self.cascade.doubts.add("img", "srcset");
        }
        if d.attribute(node, "usemap").is_some() {
            self.cascade.doubts.add("img", "map");
        }
        let known = d.attribute(node, "src").and_then(|s| self.pictures.get(s.trim()).copied());
        Content::Picture(known)
    }

    fn field(&mut self, node: Id, style: &Arc<Style>) -> Content {
        let d = self.document();
        let kind = d.attribute(node, "type").unwrap_or("text").to_ascii_lowercase();
        let is_text = !matches!(
            kind.as_str(),
            "checkbox"
                | "radio"
                | "image"
                | "range"
                | "color"
                | "file"
                | "date"
                | "time"
                | "month"
                | "week"
                | "datetime-local"
        );
        if !is_text && !matches!(kind.as_str(), "checkbox" | "radio") || d.name(node) == "select" {
            self.cascade.doubts.add("input", &kind);
        }
        let own = match d.name(node) {
            "textarea" => d.text(node).trim_start_matches('\n').to_owned(),
            _ => d.attribute(node, "value").map(str::to_owned).unwrap_or_else(|| match kind.as_str() {
                "submit" => "Submit".into(),
                "reset" => "Reset".into(),
                _ => String::new(),
            }),
        };
        let hint = d.attribute(node, "placeholder").unwrap_or_default();
        let is_hint = own.is_empty() && !hint.is_empty();
        let shown = match kind.as_str() {
            "password" if !is_hint => "\u{2022}".repeat(own.chars().count()),
            "checkbox" | "radio" => String::new(),
            _ if is_hint => hint.to_owned(),
            _ => own,
        };
        let mut style = style.clone();
        if is_hint {
            Arc::make_mut(&mut style).inherited.color = 0xff75_7575;
        }
        let mut line = Builder::default();
        let around =
            Around { style, node, shift: 0.0, edge: Vertical::Baseline, decorations: Arc::default() };
        line.text(&shown, &around);
        let is_on = d.attribute(node, "checked").is_some();
        let kind = match kind.as_str() {
            "password" => FieldKind::Password,
            "checkbox" => FieldKind::CheckBox(is_on),
            "radio" => FieldKind::Radio(is_on),
            "button" | "submit" | "reset" => FieldKind::Button,
            _ => FieldKind::Text,
        };
        let is_multiline = d.name(node) == "textarea";
        Content::Field(Field { kind, paragraph: line.paragraph, is_hint, is_multiline })
    }

    /// Each child of a flexible box is a box, and text between them too.
    fn flex_content(&mut self, node: Id, style: &Arc<Style>, decorations: &Arc<Vec<Decoration>>) -> Content {
        let mut children = Children { count: self.first_number(node), ..Children::default() };
        let decorations = self.decorate(style, decorations);
        let around = Around { style: style.clone(), node, shift: 0.0, edge: Vertical::Baseline, decorations };
        for part in [Pseudo::Before, Pseudo::After] {
            if self.cascade.part(node, part, style).is_some_and(|p| p.own.content.as_deref() != Some("")) {
                self.cascade.doubts.add("::before", "in a flexible box");
            }
        }
        let d = self.document();
        for child in &d.nodes[node].children {
            self.child(*child, &around, &mut children);
            if d.element(*child).is_some() {
                self.flush(&mut children, &around);
            }
        }
        self.flush(&mut children, &around);
        let mut items = children.blocks;
        items.sort_by_key(|id| self.boxes[*id].style.own.order);
        Content::Flex(items)
    }

    // --- Tables ---

    fn table(&mut self, node: Id, style: &Arc<Style>, decorations: &Arc<Vec<Decoration>>) -> Table {
        let d = self.document();
        let mut table = Table::default();
        // Rows of the head come first and those of the foot last, wherever they are in the document.
        let mut groups: [Vec<(Id, Arc<Style>)>; 3] = Default::default();
        for child in &d.nodes[node].children {
            if d.element(*child).is_none() {
                continue;
            }
            let own = Arc::new(self.cascade.element(*child, style));
            match own.own.display {
                Display::None => {}
                Display::Caption => {
                    let id = self.block_box(*child, &own, decorations);
                    table.caption = Some(id);
                }
                Display::Column => self.columns(*child, &own, &mut table),
                Display::HeaderGroup => self.rows_of(*child, &own, &mut groups[0]),
                Display::FooterGroup => self.rows_of(*child, &own, &mut groups[2]),
                Display::RowGroup => self.rows_of(*child, &own, &mut groups[1]),
                Display::Row => groups[1].push((*child, own)),
                _ => self.cascade.doubts.add("table", "other parts"),
            }
        }
        /// Cells of rows above that reach down, by column: how many rows are left.
        type Reach = Vec<usize>;
        let mut reach: Reach = Vec::new();
        for (row, row_style) in groups.into_iter().flatten() {
            let index = table.rows.len();
            let mut column = 0;
            for child in &d.nodes[row].children {
                if d.element(*child).is_none() {
                    continue;
                }
                let own = Arc::new(self.cascade.element(*child, &row_style));
                match own.own.display {
                    Display::None => continue,
                    Display::Cell => {}
                    _ => {
                        self.cascade.doubts.add("table", "other parts");
                        continue;
                    }
                }
                while reach.get(column).is_some_and(|left| *left > 0) {
                    column += 1;
                }
                let span = |name: &str, most: usize| {
                    d.attribute(*child, name)
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, most)
                };
                let (columns, rows) = (span("colspan", 1000), span("rowspan", 65_534));
                let id = self.block_box(*child, &own, decorations);
                table.cells.push(Cell { id, row: index, column, rows, columns });
                if reach.len() < column + columns {
                    reach.resize(column + columns, 0);
                }
                reach[column..column + columns].fill(rows);
                column += columns;
            }
            reach.iter_mut().for_each(|left| *left = left.saturating_sub(1));
            table.rows.push(Row { style: row_style, y: 0.0, height: 0.0 });
        }
        table.columns = table.cells.iter().map(|c| c.column + c.columns).max().unwrap_or(0);
        let rows = table.rows.len();
        for cell in &mut table.cells {
            cell.rows = cell.rows.min(rows - cell.row);
        }
        table
    }

    fn block_box(&mut self, node: Id, style: &Arc<Style>, decorations: &Arc<Vec<Decoration>>) -> BoxId {
        let id = self.add(Box::new(style.clone(), Some(node), Content::Blocks(Vec::new())));
        let holds = style.own.position != Position::Static;
        if holds {
            self.holders.push(id);
        }
        let content = self.block_content(node, style, decorations);
        self.boxes[id].content = content;
        if holds {
            self.holders.pop();
        }
        id
    }

    fn rows_of(&mut self, group: Id, style: &Arc<Style>, into: &mut Vec<(Id, Arc<Style>)>) {
        let d = self.document();
        for child in &d.nodes[group].children {
            if d.element(*child).is_none() {
                continue;
            }
            let mut own = self.cascade.element(*child, style);
            // The background of the group shows through its rows.
            if own.own.background == 0 {
                own.own.background = style.own.background;
            }
            match own.own.display {
                Display::Row => into.push((*child, Arc::new(own))),
                Display::None => {}
                _ => self.cascade.doubts.add("table", "other parts"),
            }
        }
    }

    fn columns(&mut self, node: Id, style: &Arc<Style>, table: &mut Table) {
        let d = self.document();
        let count = |id: Id| {
            d.attribute(id, "span").and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000)
        };
        let inside: Vec<Id> =
            d.nodes[node].children.iter().copied().filter(|c| d.name(*c) == "col").collect();
        if style.own.background != 0 {
            self.cascade.doubts.add("table", "background of columns");
        }
        if inside.is_empty() {
            table.widths.extend(std::iter::repeat_n(style.own.width, count(node)));
        }
        for col in inside {
            let own = self.cascade.element(col, style);
            table.widths.extend(std::iter::repeat_n(own.own.width, count(col)));
        }
    }
}
