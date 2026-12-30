//! Finds the size and the place of each box. All numbers are pixels of the screen.

use super::boxes::{Box, BoxId, Content};
use super::fonts::Fonts;
use super::lines::{Atom, Paragraph};
use super::style::{Align, Display, Place, Position, Style, Vertical};
use super::values::Length;

/// Margins that touch become one: the largest above zero and the least below it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Margin {
    up: f32,
    down: f32,
}

impl Margin {
    fn of(value: f32) -> Margin {
        Margin { up: value.max(0.0), down: value.min(0.0) }
    }

    fn with(self, other: Margin) -> Margin {
        Margin { up: self.up.max(other.up), down: self.down.min(other.down) }
    }

    fn sum(self) -> f32 {
        self.up + self.down
    }
}

/// What a block tells the one around it. Margins of its first and last child can reach through its edges.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome {
    top: Margin,
    bottom: Margin,
    /// It is empty, so that its margins above and below touch each other.
    is_through: bool,
}

/// How a box gets its width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    /// As wide as the room, minus its margins.
    Fill(f32),
    /// As wide as its content, but no wider than the room.
    Fit(f32),
    /// The border box is this wide.
    Exact(f32),
}

pub struct Layout<'a> {
    pub fonts: &'a Fonts,
    pub boxes: &'a mut Vec<Box>,
    /// Sizes of the pictures, in pixels of the page.
    pub pictures: &'a [(f32, f32)],
    pub window: (f32, f32),
    /// The page is an old one, for which some rules are different.
    pub is_quirky: bool,
    /// Boxes that scroll by themselves and have more in them than they show.
    pub overflows: bool,
    /// The borders of the cell that is laid out now, when it shares them with others.
    pub(super) border_of_cell: Option<(BoxId, [f32; 4])>,
}

impl Layout<'_> {
    pub fn px(&self, css: f32) -> f32 {
        css * self.fonts.density
    }

    /// Pixels for a length, when `whole` is the size that percentages count from.
    pub fn length(&self, l: Length, whole: f32) -> Option<f32> {
        match l {
            Length::Auto => None,
            Length::Px(px) => Some(self.px(px)),
            Length::Percent(p) => Some(whole * p / 100.0),
            Length::Mix(p, px) => Some(whole * p / 100.0 + self.px(px)),
        }
    }

    /// Lays out the whole document. Gives its height.
    pub fn document(&mut self, root: BoxId) -> f32 {
        let (width, _) = self.window;
        self.place_box(root, Width::Fill(width), Some(self.window.1));
        let b = &self.boxes[root];
        let (top, bottom) = (b.margin[0], b.margin[2]);
        self.boxes[root].y = top;
        let height = top + self.boxes[root].height + bottom;
        if self.is_quirky {
            self.fill_window(root);
        }
        height
    }

    /// The first two boxes of an old page are as high as the window at least. That is no content, so it does not count.
    fn fill_window(&mut self, root: BoxId) {
        let mut room = self.window.1;
        let body = match &self.boxes[root].content {
            Content::Blocks(children) => children.first().copied(),
            _ => None,
        };
        for id in std::iter::once(root).chain(body) {
            let b = &mut self.boxes[id];
            if b.style.own.height != Length::Auto {
                return;
            }
            b.height = b.height.max(room - b.margin[0] - b.margin[2]);
            room = b.height - b.edge(0) - b.edge(2);
        }
    }

    /// Reads margins, borders and padding. Percentages count from the width of the room, also for the sides above and below.
    pub fn edges(&mut self, id: BoxId, room: f32) {
        let style = self.boxes[id].style.clone();
        let side = |l: Length| self.length(l, room).unwrap_or(0.0);
        let margin = style.own.margin.map(side);
        let padding = style.own.padding.map(|l| side(l).max(0.0));
        // Lines have whole pixels, and at least one.
        let border = [0, 1, 2, 3].map(|s| {
            let width = self.px(style.border(s));
            if width > 0.0 { width.floor().max(1.0) } else { 0.0 }
        });
        let border = self.border_of_cell.filter(|(cell, _)| *cell == id).map_or(border, |(_, b)| b);
        let b = &mut self.boxes[id];
        (b.margin, b.padding, b.border) = (margin, padding, border);
    }

    fn is_border_box(style: &Style) -> bool {
        style.own.is_border_box
    }

    /// A width or height of a style as one of the border box.
    fn border_size(&self, id: BoxId, l: Length, whole: f32, is_width: bool) -> Option<f32> {
        let b = &self.boxes[id];
        let edges = if is_width { b.edge(1) + b.edge(3) } else { b.edge(0) + b.edge(2) };
        let size = self.length(l, whole)?;
        Some(if Self::is_border_box(&b.style) { size.max(edges) } else { size.max(0.0) + edges })
    }

    /// The least and the largest width that the content of a box wants, as border boxes, without margins.
    pub fn extremes(&mut self, id: BoxId) -> (f32, f32) {
        if let Some(known) = self.boxes[id].extremes {
            return known;
        }
        self.edges(id, 0.0);
        let style = self.boxes[id].style.clone();
        let is_table = matches!(self.boxes[id].content, Content::Table(_));
        let fixed = match style.own.width {
            Length::Px(_) => self.border_size(id, style.own.width, 0.0, true),
            _ => None,
        };
        let sides = self.boxes[id].edge(1) + self.boxes[id].edge(3);
        let mut out = match fixed {
            Some(width) if !is_table => (width, width),
            _ => {
                let (least, most) = self.content_extremes(id);
                (least + sides, most.max(least) + sides)
            }
        };
        if let Some(width) = fixed.filter(|_| is_table) {
            out = (out.0, out.0.max(width));
        }
        let limit = |l: Length| match l {
            Length::Px(_) => self.border_size(id, l, 0.0, true),
            _ => None,
        };
        if let Some(most) = limit(style.own.most.0) {
            out = (out.0.min(most), out.1.min(most));
        }
        if let Some(least) = limit(style.own.least.0) {
            out = (out.0.max(least), out.1.max(least));
        }
        self.boxes[id].extremes = Some(out);
        out
    }

    fn content_extremes(&mut self, id: BoxId) -> (f32, f32) {
        let children = match &self.boxes[id].content {
            Content::Blocks(children) | Content::Flex(children) => children.clone(),
            Content::Lines(_) => {
                return self.with_paragraph(id, |me, p, style| {
                    me.measure(p, style);
                    p.extremes()
                });
            }
            Content::Table(_) => return self.table_extremes(id),
            Content::Picture(_) | Content::Field(_) => {
                let width = self.replaced_size(id, None, None).0;
                return (width, width);
            }
        };
        let style = self.boxes[id].style.clone();
        let adds = matches!(self.boxes[id].content, Content::Flex(_)) && !style.own.is_column;
        let gap = self.length(style.own.gap.1, 0.0).unwrap_or(0.0);
        let (mut least, mut most) = (0.0f32, 0.0f32);
        for (i, child) in children.into_iter().enumerate() {
            let (a, b) = self.extremes(child);
            let margins = self.boxes[child].margin[1] + self.boxes[child].margin[3];
            let (a, b) = (a + margins, b + margins);
            if adds {
                let gap = if i > 0 { gap } else { 0.0 };
                least = if style.own.wraps { least.max(a) } else { least + a + gap };
                most += b + gap;
            } else {
                (least, most) = (least.max(a), most.max(b));
            }
        }
        (least, most)
    }

    /// Takes the paragraph out of a box while the layout works with it.
    pub(super) fn with_paragraph<R>(
        &mut self,
        id: BoxId,
        work: impl FnOnce(&mut Self, &mut Paragraph, &Style) -> R,
    ) -> R {
        let style = self.boxes[id].style.clone();
        let Content::Lines(paragraph) = &mut self.boxes[id].content else {
            return work(self, &mut Paragraph::default(), &style);
        };
        let mut paragraph = std::mem::take(paragraph);
        let result = work(self, &mut paragraph, &style);
        self.boxes[id].content = Content::Lines(paragraph);
        result
    }

    fn atoms(&self) -> impl Fn(BoxId) -> Atom + '_ {
        |id| self.atom(id)
    }

    /// Sizes of a box in a line. Its base line is that of its last line of text, or its lower edge.
    fn atom(&self, id: BoxId) -> Atom {
        let b = &self.boxes[id];
        let (width, height) = match b.extremes {
            // Before the layout only the width counts.
            Some((_, most)) if b.width == 0.0 => (most, 0.0),
            _ => (b.width, b.height),
        };
        let height = height + b.margin[0] + b.margin[2];
        let inner = if b.style.own.clips.1 { None } else { self.last_baseline(id) };
        let mut baseline = inner.map_or(height, |y| y + b.margin[0]);
        // The strut is not known here. The letters around most boxes have the size of their own.
        let font = self.fonts.of(&b.style);
        match b.style.own.vertical {
            Vertical::Middle => baseline = height / 2.0 + (font.metrics.x_height.abs() / 2.0),
            Vertical::TextTop => baseline = font.ascent,
            Vertical::TextBottom => baseline = height - font.descent,
            _ => {}
        }
        Atom { width: width + b.margin[1] + b.margin[3], height, baseline }
    }

    /// The base line of the last line inside of a box, from its upper edge.
    fn last_baseline(&self, id: BoxId) -> Option<f32> {
        let b = &self.boxes[id];
        match &b.content {
            Content::Lines(p) => p.last_baseline().map(|y| y + b.edge(0)),
            Content::Field(f) => {
                Some(f.paragraph.last_baseline().unwrap_or(self.fonts.of(&b.style).ascent) + b.edge(0))
            }
            Content::Blocks(children) => {
                children.iter().rev().find_map(|c| self.last_baseline(*c).map(|y| y + self.boxes[*c].y))
            }
            Content::Flex(children) => {
                children.first().and_then(|c| self.first_baseline(*c).map(|y| y + self.boxes[*c].y))
            }
            Content::Table(table) => {
                let first = table.cells.iter().find(|c| c.row == 0)?;
                self.first_baseline(first.id).map(|y| y + self.boxes[first.id].y)
            }
            Content::Picture(_) => None,
        }
    }

    pub fn first_baseline(&self, id: BoxId) -> Option<f32> {
        let b = &self.boxes[id];
        match &b.content {
            Content::Lines(p) => p.first_baseline().map(|y| y + b.edge(0)),
            Content::Blocks(children) | Content::Flex(children) => {
                children.iter().find_map(|c| self.first_baseline(*c).map(|y| y + self.boxes[*c].y))
            }
            _ => self.last_baseline(id),
        }
    }

    pub(super) fn measure(&mut self, p: &mut Paragraph, style: &Style) {
        let atoms: Vec<BoxId> = p.runs.iter().filter_map(|r| r.atom).collect();
        // Letters do not change, only boxes do.
        if p.is_measured() && atoms.is_empty() {
            return;
        }
        for atom in atoms {
            self.extremes(atom);
        }
        p.measure(self.fonts, style, &self.atoms());
    }

    /// Finds the size of a box and lays out what is inside. The caller sets its place. `whole` is the height of the room, if
    /// that is fixed.
    pub fn place_box(&mut self, id: BoxId, width: Width, whole: Option<f32>) {
        self.lay_out(id, width, whole, None);
    }

    /// The same with a fixed height of the border box, for tables and flexible boxes.
    pub fn stretch_box(&mut self, id: BoxId, width: f32, height: f32) {
        self.lay_out(id, Width::Exact(width), Some(height), Some(height));
    }

    fn lay_out(&mut self, id: BoxId, width: Width, whole: Option<f32>, fixed: Option<f32>) -> Outcome {
        let style = self.boxes[id].style.clone();
        let room = match width {
            Width::Fill(room) | Width::Fit(room) | Width::Exact(room) => room,
        };
        // The room of a box with a fixed width is not known here, and its percentages are set already.
        if !matches!(width, Width::Exact(_)) {
            self.edges(id, room);
        } else {
            let old = self.boxes[id].margin;
            self.edges(id, room);
            self.boxes[id].margin = old;
        }
        let is_replaced = matches!(self.boxes[id].content, Content::Picture(_) | Content::Field(_));
        let is_table = matches!(self.boxes[id].content, Content::Table(_));
        let margins = self.boxes[id].margin[1] + self.boxes[id].margin[3];
        let named = self.border_size(id, style.own.width, room, true);
        let mut own = match (width, named) {
            (Width::Exact(width), _) => width,
            (_, Some(width)) if !is_replaced => width,
            _ if is_replaced => {
                let height = whole.and_then(|w| self.border_size(id, style.own.height, w, false));
                self.replaced_size(id, named, height).0
            }
            (Width::Fill(room), _) if !is_table => (room - margins).max(0.0),
            (Width::Fill(room) | Width::Fit(room), _) => {
                let (least, most) = self.extremes(id);
                // Finding the widths has read the edges without the room.
                self.edges(id, room);
                most.min((room - margins).max(least))
            }
        };
        if !matches!(width, Width::Exact(_)) {
            if let Some(most) = self.border_size(id, style.own.most.0, room, true) {
                own = own.min(most);
            }
            if let Some(least) = self.border_size(id, style.own.least.0, room, true) {
                own = own.max(least);
            }
        }
        if is_table && !matches!(width, Width::Exact(_)) {
            let least = self.extremes(id).0;
            self.edges(id, room);
            own = own.max(least);
        }
        let own = own.max(0.0);
        self.boxes[id].width = own;
        let sides = self.boxes[id].edge(1) + self.boxes[id].edge(3);
        let inner = (own - sides).max(0.0);
        let ends = self.boxes[id].edge(0) + self.boxes[id].edge(2);
        let named_height = match (fixed, style.own.height) {
            (Some(height), _) => Some(height),
            (None, Length::Px(_)) => self.border_size(id, style.own.height, 0.0, false),
            (None, l) => whole.and_then(|w| self.border_size(id, l, w, false)),
        };
        let inner_whole = named_height.map(|h| (h - ends).max(0.0));
        let (content, mut outcome) = self.content(id, inner, inner_whole);
        let limit = |me: &Self, l: Length| match l {
            Length::Px(_) => me.border_size(id, l, 0.0, false),
            l => whole.and_then(|w| me.border_size(id, l, w, false)),
        };
        let mut height = named_height.unwrap_or(content + ends);
        if is_replaced && fixed.is_none() {
            height = self.replaced_size(id, Some(own), named_height).1;
        }
        if is_table {
            height = height.max(content + ends);
        }
        if fixed.is_none() {
            if let Some(most) = limit(self, style.own.most.1) {
                height = height.min(most);
            }
            if let Some(least) = limit(self, style.own.least.1) {
                height = height.max(least);
            }
        }
        if style.own.clips.1 && content + ends > height + 1.0 {
            self.overflows = true;
        }
        self.boxes[id].height = height;
        outcome.is_through &= height == 0.0;
        self.place_above(id);
        let margin = self.boxes[id].margin;
        if outcome.is_through {
            let all =
                outcome.top.with(outcome.bottom).with(Margin::of(margin[0])).with(Margin::of(margin[2]));
            return Outcome { top: all, bottom: all, is_through: true };
        }
        // A box with a height of its own keeps the margin of its last child inside.
        let bottom = if named_height.is_some() || height > content + ends {
            Margin::default()
        } else {
            outcome.bottom
        };
        Outcome {
            top: outcome.top.with(Margin::of(margin[0])),
            bottom: bottom.with(Margin::of(margin[2])),
            is_through: false,
        }
    }

    /// Lays out what is inside of a box that is `width` wide there. Gives the height of it.
    fn content(&mut self, id: BoxId, width: f32, height: Option<f32>) -> (f32, Outcome) {
        match &self.boxes[id].content {
            Content::Blocks(children) => {
                let children = children.clone();
                self.blocks(id, &children, width, height)
            }
            Content::Lines(_) => {
                let height = self.with_paragraph(id, |me, p, style| me.lines(p, style, width));
                (height, Outcome { is_through: height == 0.0, ..Outcome::default() })
            }
            Content::Flex(_) => (self.flex(id, width, height), Outcome::default()),
            Content::Table(_) => (self.table(id, width, height), Outcome::default()),
            Content::Picture(_) => (0.0, Outcome::default()),
            Content::Field(_) => (self.field(id, width), Outcome::default()),
        }
    }

    fn lines(&mut self, p: &mut Paragraph, style: &Style, width: f32) -> f32 {
        self.measure(p, style);
        let atoms: Vec<BoxId> = p.runs.iter().filter_map(|r| r.atom).collect();
        for atom in &atoms {
            self.place_box(*atom, Width::Fit(width), None);
        }
        if !atoms.is_empty() {
            // Boxes with a width in percent know it only now.
            p.set_atoms(&self.atoms());
        }
        let height = p.arrange(self.fonts, style, width, self.is_quirky, &self.atoms());
        for line in &p.lines {
            for piece in &line.pieces {
                let run = &p.runs[piece.run];
                let Some(id) = run.atom else { continue };
                let atom = self.atom(id);
                let y = match run.edge {
                    Vertical::Top => line.y,
                    Vertical::Bottom => line.y + line.height - atom.height,
                    _ => line.y + line.baseline + run.shift - atom.baseline,
                };
                let b = &mut self.boxes[id];
                (b.x, b.y) = (piece.x + b.margin[3], y + b.margin[0]);
            }
        }
        height
    }

    /// Whether margins of children stay inside of a box.
    fn is_closed(&self, id: BoxId) -> bool {
        let b = &self.boxes[id];
        let own = &b.style.own;
        own.clips.0
            || own.clips.1
            || own.position == Position::Absolute
            || !matches!(own.display, Display::Block | Display::ListItem)
            || b.node.is_some() && id == 0
    }

    fn blocks(&mut self, id: BoxId, children: &[BoxId], width: f32, height: Option<f32>) -> (f32, Outcome) {
        let (left, top) = (self.boxes[id].edge(3), self.boxes[id].edge(0));
        let is_closed = self.is_closed(id);
        let reaches_up = !is_closed && top == 0.0;
        let reaches_down = !is_closed && self.boxes[id].edge(2) == 0.0;
        let align = self.boxes[id].style.inherited.align;
        let (mut y, mut margin, mut at_start) = (0.0f32, Margin::default(), true);
        let mut out = Outcome { is_through: !is_closed, ..Outcome::default() };
        for child in children {
            let is_row = matches!(self.boxes[*child].content, Content::Table(_));
            let done = self.lay_out(
                *child,
                if is_row { Width::Fit(width) } else { Width::Fill(width) },
                height,
                None,
            );
            self.align_block(*child, width, left, align);
            if done.is_through {
                margin = margin.with(done.top);
                self.boxes[*child].y = top + y + if at_start && reaches_up { 0.0 } else { margin.sum() };
                continue;
            }
            margin = margin.with(done.top);
            if at_start && reaches_up {
                out.top = out.top.with(margin);
            } else {
                y += margin.sum();
            }
            self.boxes[*child].y = top + y;
            y += self.boxes[*child].height;
            margin = done.bottom;
            at_start = false;
            out.is_through = false;
        }
        if at_start && out.is_through {
            out.top = out.top.with(margin);
            return (0.0, out);
        }
        out.is_through = false;
        if reaches_down && height.is_none() {
            out.bottom = margin;
        } else {
            y += margin.sum();
        }
        (y.max(0.0), out)
    }

    /// The place of a block beside the left edge: margins that are `auto` share what is left.
    fn align_block(&mut self, id: BoxId, width: f32, left: f32, align: Align) {
        let b = &self.boxes[id];
        let rest = width - b.width - b.margin[1] - b.margin[3];
        let auto = (b.style.own.margin[3] == Length::Auto, b.style.own.margin[1] == Length::Auto);
        let moved = match auto {
            _ if rest <= 0.0 => 0.0,
            (true, true) => rest / 2.0,
            (true, false) => rest,
            (false, true) => 0.0,
            (false, false) => match align {
                Align::CenterAll => rest / 2.0,
                Align::RightAll => rest,
                _ if b.style.inherited.is_rtl => rest,
                _ => 0.0,
            },
        };
        let b = &mut self.boxes[id];
        b.x = left + b.margin[3] + moved;
        if b.style.own.position == Position::Relative {
            self.shift(id);
        }
    }

    /// `position: relative` moves the picture of a box, not its place. Children count from the box, so they move with it.
    fn shift(&mut self, id: BoxId) {
        let own = self.boxes[id].style.own.inset;
        let read = |l: Length| self.length(l, 0.0);
        let x = read(own[3]).or(read(own[1]).map(|r| -r)).unwrap_or(0.0);
        self.boxes[id].x += x;
    }

    /// How far a relative box is moved down.
    pub fn shift_down(&self, id: BoxId) -> f32 {
        let b = &self.boxes[id];
        if b.style.own.position != Position::Relative {
            return 0.0;
        }
        let read = |l: Length| self.length(l, 0.0);
        read(b.style.own.inset[0]).or(read(b.style.own.inset[2]).map(|r| -r)).unwrap_or(0.0)
    }

    /// Boxes with places of their own above this one.
    fn place_above(&mut self, id: BoxId) {
        for above in self.boxes[id].above.clone() {
            let holder = &self.boxes[id];
            let (width, height) = (
                holder.width - holder.border[1] - holder.border[3],
                holder.height - holder.border[0] - holder.border[2],
            );
            let corner = (holder.border[3], holder.border[0]);
            let inset = self.boxes[above].style.own.inset;
            let [top, right, bottom, left] = [(0, height), (1, width), (2, height), (3, width)]
                .map(|(i, whole)| self.length(inset[i], whole));
            let is_auto = self.boxes[above].style.own.width == Length::Auto;
            let want = match (left, right) {
                (Some(l), Some(r)) if is_auto => Width::Fill((width - l - r).max(0.0)),
                _ => Width::Fit((width - left.unwrap_or(0.0) - right.unwrap_or(0.0)).max(0.0)),
            };
            self.place_box(above, want, Some(height));
            if let (Some(t), Some(b), Length::Auto) = (top, bottom, self.boxes[above].style.own.height) {
                let (own, margin) = (self.boxes[above].width, self.boxes[above].margin);
                self.stretch_box(above, own, (height - t - b - margin[0] - margin[2]).max(0.0));
            }
            let b = &mut self.boxes[above];
            b.x = corner.0
                + match (left, right) {
                    (Some(l), _) => l + b.margin[3],
                    (None, Some(r)) => width - r - b.width - b.margin[1],
                    _ => b.margin[3],
                };
            b.y = corner.1
                + match (top, bottom) {
                    (Some(t), _) => t + b.margin[0],
                    (None, Some(d)) => height - d - b.height - b.margin[2],
                    _ => b.margin[0],
                };
        }
    }

    // --- Pictures and fields ---

    /// The border box of a picture or a field.
    fn replaced_size(&self, id: BoxId, width: Option<f32>, height: Option<f32>) -> (f32, f32) {
        let b = &self.boxes[id];
        let (sides, ends) = (b.edge(1) + b.edge(3), b.edge(0) + b.edge(2));
        let named = |l: Length, is_width: bool| match l {
            Length::Px(_) => self.border_size(id, l, 0.0, is_width),
            _ => None,
        };
        let width = width.or_else(|| named(b.style.own.width, true)).map(|w| (w - sides).max(0.0));
        let height = height.or_else(|| named(b.style.own.height, false)).map(|h| (h - ends).max(0.0));
        let natural = match &b.content {
            Content::Picture(Some(at)) => {
                let (w, h) = self.pictures[*at];
                (self.px(w), self.px(h))
            }
            // A missing picture has the size of its sign.
            Content::Picture(None) => (self.px(16.0), self.px(16.0)),
            Content::Field(_) => {
                let font = self.fonts.of(&b.style);
                let size = self.px(b.style.inherited.font_size);
                let line = font.ascent + font.descent + font.gap;
                // As wide as twenty letters of an average width.
                return (width.unwrap_or(size * 0.5 * 20.0) + sides, height.unwrap_or(line) + ends);
            }
            _ => (0.0, 0.0),
        };
        let ratio = if natural.0 > 0.0 { natural.1 / natural.0 } else { 0.0 };
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ratio),
            (None, Some(h)) => (if ratio > 0.0 { h / ratio } else { natural.0 }, h),
            (None, None) => natural,
        };
        (w + sides, h + ends)
    }

    fn field(&mut self, id: BoxId, width: f32) -> f32 {
        let style = self.boxes[id].style.clone();
        let Content::Field(field) = &mut self.boxes[id].content else { return 0.0 };
        let mut p = std::mem::take(&mut field.paragraph);
        p.measure(self.fonts, &style, &|_| Atom::default());
        let height = p.arrange(self.fonts, &style, width, false, &|_| Atom::default());
        if let Content::Field(field) = &mut self.boxes[id].content {
            field.paragraph = p;
        }
        height
    }

    // --- Flexible boxes ---

    fn flex(&mut self, id: BoxId, width: f32, height: Option<f32>) -> f32 {
        use taffy::prelude as t;
        let style = self.boxes[id].style.clone();
        let own = &style.own;
        let Content::Flex(children) = &self.boxes[id].content else { return 0.0 };
        let children = children.clone();
        let mut tree: t::TaffyTree<BoxId> = t::TaffyTree::new();
        tree.disable_rounding();
        let mut nodes = Vec::new();
        for child in &children {
            self.edges(*child, width);
            let item = self.flex_item(*child, width, height);
            match tree.new_leaf_with_context(item, *child) {
                Ok(node) => nodes.push(node),
                // Only a tree of another kind has errors here.
                Err(_) => return 0.0,
            }
        }
        let gap = |l: Length, whole: f32| t::LengthPercentage::length(self.length(l, whole).unwrap_or(0.0));
        let direction = match (own.is_column, own.is_reverse) {
            (false, false) => t::FlexDirection::Row,
            (false, true) => t::FlexDirection::RowReverse,
            (true, false) => t::FlexDirection::Column,
            (true, true) => t::FlexDirection::ColumnReverse,
        };
        let outer = t::Style {
            display: t::Display::Flex,
            size: t::Size {
                width: t::Dimension::length(width),
                height: height.map_or(t::Dimension::auto(), t::Dimension::length),
            },
            flex_direction: direction,
            flex_wrap: if own.wraps { t::FlexWrap::Wrap } else { t::FlexWrap::NoWrap },
            gap: t::Size { width: gap(own.gap.1, width), height: gap(own.gap.0, height.unwrap_or(0.0)) },
            align_items: align_items(own.align_items.unwrap_or(Place::Stretch)),
            align_content: align_content(own.align_content.unwrap_or(Place::Stretch)),
            justify_content: align_content(own.justify.unwrap_or(Place::Start)),
            ..t::Style::default()
        };
        let Ok(root) = tree.new_with_children(outer, &nodes) else { return 0.0 };
        let room =
            t::Size { width: t::AvailableSpace::Definite(width), height: t::AvailableSpace::MaxContent };
        let done = tree.compute_layout_with_measure(root, room, |inputs, _, child, item| {
            let child = child.map(|c| *c);
            taffy::compute_leaf_layout(
                inputs,
                item,
                |_, _| 0.0,
                |known, space| {
                    let Some(child) = child else { return t::Size::ZERO };
                    self.measure_item(child, known, space)
                },
            )
        });
        if done.is_err() {
            return 0.0;
        }
        let (left, top) = (self.boxes[id].edge(3), self.boxes[id].edge(0));
        for (child, node) in children.iter().zip(&nodes) {
            let Ok(place) = tree.layout(*node).copied() else { continue };
            self.stretch_box(*child, place.size.width, place.size.height);
            let b = &mut self.boxes[*child];
            (b.x, b.y) = (left + place.location.x, top + place.location.y);
        }
        tree.layout(root).map_or(0.0, |l| l.size.height)
    }

    /// The size that the content of an item wants, without its edges, which the algorithm adds.
    fn measure_item(
        &mut self,
        id: BoxId,
        known: taffy::Size<Option<f32>>,
        space: taffy::Size<taffy::AvailableSpace>,
    ) -> taffy::Size<f32> {
        let sides = self.boxes[id].edge(1) + self.boxes[id].edge(3);
        let ends = self.boxes[id].edge(0) + self.boxes[id].edge(2);
        let width = known.width.map_or_else(
            || {
                let (least, most) = self.extremes(id);
                match space.width {
                    taffy::AvailableSpace::MinContent => least,
                    taffy::AvailableSpace::MaxContent => most,
                    taffy::AvailableSpace::Definite(room) => most.min(least.max(room + sides)),
                }
            },
            |w| w + sides,
        );
        let height = known.height.unwrap_or_else(|| {
            let old = self.boxes[id].margin;
            self.lay_out(id, Width::Exact(width), None, None);
            self.boxes[id].margin = old;
            (self.boxes[id].height - ends).max(0.0)
        });
        taffy::Size { width: (width - sides).max(0.0), height }
    }

    fn flex_item(&self, id: BoxId, width: f32, height: Option<f32>) -> taffy::prelude::Style {
        use taffy::prelude as t;
        let b = &self.boxes[id];
        let own = &b.style.own;
        let auto = |l: Length, whole: Option<f32>| match (l, whole) {
            (Length::Percent(_) | Length::Mix(..), None) => t::LengthPercentageAuto::auto(),
            (l, whole) => self
                .length(l, whole.unwrap_or(0.0))
                .map_or(t::LengthPercentageAuto::auto(), t::LengthPercentageAuto::length),
        };
        let size = |l: Length, whole: Option<f32>| match (l, whole) {
            (Length::Percent(_) | Length::Mix(..), None) => t::Dimension::auto(),
            (l, whole) => {
                self.length(l, whole.unwrap_or(0.0)).map_or(t::Dimension::auto(), t::Dimension::length)
            }
        };
        let fixed = |v: [f32; 4]| t::Rect {
            top: t::LengthPercentage::length(v[0]),
            right: t::LengthPercentage::length(v[1]),
            bottom: t::LengthPercentage::length(v[2]),
            left: t::LengthPercentage::length(v[3]),
        };
        let w = Some(width);
        // Pictures keep their shape, and fields their size, when the page names none.
        let is_replaced = matches!(b.content, Content::Picture(_));
        t::Style {
            box_sizing: if own.is_border_box { t::BoxSizing::BorderBox } else { t::BoxSizing::ContentBox },
            overflow: taffy::Point {
                x: if own.clips.0 { taffy::Overflow::Hidden } else { taffy::Overflow::Visible },
                y: if own.clips.1 { taffy::Overflow::Hidden } else { taffy::Overflow::Visible },
            },
            size: t::Size { width: size(own.width, w), height: size(own.height, height) },
            min_size: t::Size { width: auto(own.least.0, w), height: auto(own.least.1, height) },
            max_size: t::Size { width: auto(own.most.0, w), height: auto(own.most.1, height) },
            margin: t::Rect {
                top: auto(own.margin[0], w),
                right: auto(own.margin[1], w),
                bottom: auto(own.margin[2], w),
                left: auto(own.margin[3], w),
            },
            padding: fixed(b.padding),
            border: fixed(b.border),
            flex_basis: size(own.basis, w),
            flex_grow: own.grow,
            flex_shrink: own.shrink,
            align_self: own.align_self.map(align_items).or(is_replaced.then_some(t::AlignSelf::START)),
            ..t::Style::default()
        }
    }
}

fn align_items(place: Place) -> taffy::prelude::AlignItems {
    use taffy::prelude::AlignItems;
    match place {
        Place::Start => AlignItems::FLEX_START,
        Place::End => AlignItems::FLEX_END,
        Place::Center => AlignItems::CENTER,
        Place::Baseline => AlignItems::BASELINE,
        _ => AlignItems::STRETCH,
    }
}

fn align_content(place: Place) -> taffy::prelude::AlignContent {
    use taffy::prelude::AlignContent;
    match place {
        Place::Start | Place::Baseline => AlignContent::FLEX_START,
        Place::End => AlignContent::FLEX_END,
        Place::Center => AlignContent::CENTER,
        Place::Stretch => AlignContent::STRETCH,
        Place::Between => AlignContent::SPACE_BETWEEN,
        Place::Around => AlignContent::SPACE_AROUND,
        Place::Evenly => AlignContent::SPACE_EVENLY,
    }
}
