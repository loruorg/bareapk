//! What is where on a page: for fingers, for assistive technology, and for words that somebody looks for.

use std::collections::HashMap;
use std::ops::Range;

use super::boxes::{BoxId, Content, FieldKind};
use super::dom::{Document, Id};
use super::layout::Layout;
use super::lines::Paragraph;
use crate::page::{Node, Role};

/// A part of the text that was found: the box of its paragraph and the units in it.
pub type Match = (BoxId, Range<usize>);

pub struct Inspector<'a> {
    pub document: &'a Document,
    pub layout: &'a Layout<'a>,
    /// How many nodes of the tree have a number.
    pub count: i32,
}

fn join(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

impl Inspector<'_> {
    /// The element of the document at a place of the page.
    pub fn hit(&self, root: BoxId, at: (f32, f32)) -> Option<Id> {
        let b = &self.layout.boxes[root];
        self.hit_in(root, (b.x, b.y), at)
    }

    fn hit_in(&self, id: BoxId, (x, y): (f32, f32), at: (f32, f32)) -> Option<Id> {
        let b = &self.layout.boxes[id];
        let y = y + self.layout.shift_down(id);
        let child = |c: BoxId| {
            let c_box = &self.layout.boxes[c];
            self.hit_in(c, (x + c_box.x, y + c_box.y), at)
        };
        if let Some(found) = b.above.iter().rev().find_map(|c| child(*c)) {
            return Some(found);
        }
        let found = match &b.content {
            Content::Blocks(children) | Content::Flex(children) => {
                children.iter().rev().find_map(|c| child(*c))
            }
            Content::Table(table) => table.cells.iter().map(|c| c.id).chain(table.caption).find_map(child),
            Content::Lines(p) => {
                let (left, top) = (x + b.edge(3), y + b.edge(0));
                let line = p.lines.iter().find(|l| (top + l.y..top + l.y + l.height).contains(&at.1));
                let piece = line.and_then(|l| {
                    l.pieces.iter().find(|p| (left + p.x..left + p.x + p.width).contains(&at.0))
                });
                piece.map(|piece| {
                    let run = &p.runs[piece.run];
                    run.atom.and_then(child).unwrap_or(run.node)
                })
            }
            _ => None,
        };
        let is_inside = (x..x + b.width).contains(&at.0) && (y..y + b.height).contains(&at.1);
        found.or_else(|| b.node.filter(|_| is_inside))
    }

    // --- The tree ---

    /// The parts of the page. Places are pixels from the corner of the page.
    pub fn tree(&mut self, root: BoxId, title: String) -> Node {
        let b = &self.layout.boxes[root];
        let (x, y) = (b.x, b.y);
        let edges = [0, 0, self.layout.window.0 as i32, (y + b.height) as i32];
        let mut children = Vec::new();
        self.parts(root, (x, y), &mut children);
        Node { role: Role::Group, text: title, bounds: edges, children, ..Node::default() }
    }

    fn node(&mut self, role: Role, element: Id, edges: [f32; 4], text: String) -> Node {
        self.count += 1;
        let d = self.document;
        let link = matches!(role, Role::Link).then(|| d.closest(element, "a")).flatten();
        Node {
            id: self.count,
            role,
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            name: d.attribute(element, "id").unwrap_or_default().to_owned(),
            url: link.and_then(|a| d.attribute(a, "href")).unwrap_or_default().to_owned(),
            bounds: edges.map(|v| v.round() as i32),
            is_clickable: link.is_some(),
            is_focusable: link.is_some(),
            ..Node::default()
        }
    }

    fn link_of(&self, node: Id) -> Option<Id> {
        self.document.closest(node, "a").filter(|a| self.document.attribute(*a, "href").is_some())
    }

    fn heading_of(&self, node: Option<Id>) -> Option<(Id, u8)> {
        let node = node?;
        let level = match self.document.name(node) {
            "h1" => 1,
            "h2" => 2,
            "h3" => 3,
            "h4" => 4,
            "h5" => 5,
            "h6" => 6,
            _ => return None,
        };
        Some((node, level))
    }

    fn parts(&mut self, id: BoxId, (x, y): (f32, f32), out: &mut Vec<Node>) {
        let layout = self.layout;
        let b = &layout.boxes[id];
        if !b.style.inherited.is_visible {
            return;
        }
        let y = y + layout.shift_down(id);
        let edges = [x, y, x + b.width, y + b.height];
        if let Some((element, level)) = self.heading_of(b.node) {
            let mut inside = Vec::new();
            self.content(id, (x, y), &mut inside);
            let words = inside.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(" ");
            let mut node = self.node(Role::Heading, element, edges, words);
            node.level = level;
            node.children = inside.into_iter().filter(|n| n.role != Role::Text).collect();
            out.push(node);
        } else if let Some(name) = b.node.and_then(|n| self.document.attribute(n, "id")).map(str::to_owned) {
            // Elements with a name stay visible, because somebody may look for them.
            let mut node = self.node(Role::Group, b.node.unwrap_or(0), edges, String::new());
            node.name = name;
            self.content(id, (x, y), &mut node.children);
            out.push(node);
        } else {
            self.content(id, (x, y), out);
        }
        for above in &b.above {
            let c = &layout.boxes[*above];
            self.parts(*above, (x + c.x, y + c.y), out);
        }
    }

    fn content(&mut self, id: BoxId, (x, y): (f32, f32), out: &mut Vec<Node>) {
        let layout = self.layout;
        let b = &layout.boxes[id];
        let edges = [x, y, x + b.width, y + b.height];
        let element = b.node.unwrap_or(0);
        match &b.content {
            Content::Blocks(children) | Content::Flex(children) => {
                for child in children {
                    let c = &layout.boxes[*child];
                    self.parts(*child, (x + c.x, y + c.y), out);
                }
            }
            Content::Table(table) => {
                for child in table.caption.into_iter().chain(table.cells.iter().map(|c| c.id)) {
                    let c = &layout.boxes[child];
                    self.parts(child, (x + c.x, y + c.y), out);
                }
            }
            Content::Lines(p) => self.paragraph(id, p, (x, y), out),
            Content::Picture(_) => {
                let text = self.document.attribute(element, "alt").unwrap_or_default().to_owned();
                if !text.is_empty() {
                    out.push(self.node(Role::Picture, element, edges, text));
                }
            }
            Content::Field(field) => {
                let role = match field.kind {
                    FieldKind::Button => Role::Button,
                    FieldKind::CheckBox(_) => Role::CheckBox,
                    FieldKind::Radio(_) => Role::RadioButton,
                    _ => Role::Field,
                };
                let text = String::from_utf16_lossy(&field.paragraph.text);
                let (text, hint) = if field.is_hint { (String::new(), text) } else { (text, String::new()) };
                let mut node = self.node(role, element, edges, text);
                node.hint = hint;
                node.checked = field.kind.checked();
                node.is_clickable = role != Role::Field;
                node.is_focusable = true;
                node.is_editable = role == Role::Field;
                node.is_password = field.kind == FieldKind::Password;
                out.push(node);
            }
        }
    }

    /// Sentences, links and boxes of a paragraph. Words in other styles do not divide a sentence.
    fn paragraph(&mut self, id: BoxId, p: &Paragraph, (x, y): (f32, f32), out: &mut Vec<Node>) {
        let layout = self.layout;
        let b = &layout.boxes[id];
        let (left, top) = (x + b.edge(3), y + b.edge(0));
        /// Link, element, places and text of the part that is read now.
        type Open = (Option<Id>, Id, Option<[f32; 4]>, String);
        let mut open: Option<Open> = None;
        let close = |me: &mut Self, open: Option<Open>, out: &mut Vec<Node>| {
            let Some((link, element, Some(edges), text)) = open else { return };
            if text.trim().is_empty() {
                return;
            }
            let role = if link.is_some() { Role::Link } else { Role::Text };
            out.push(me.node(role, link.unwrap_or(element), edges, text));
        };
        for (index, run) in p.runs.iter().enumerate() {
            if let Some(atom) = run.atom {
                close(self, open.take(), out);
                let c = &layout.boxes[atom];
                let mut inside = Vec::new();
                self.parts(atom, (x + b.edge(3) + c.x, y + b.edge(0) + c.y), &mut inside);
                match self.link_of(run.node) {
                    Some(link) => {
                        let words = inside.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(" ");
                        let edges = [left + c.x, top + c.y, left + c.x + c.width, top + c.y + c.height];
                        out.push(self.node(Role::Link, link, edges, words));
                    }
                    None => out.extend(inside),
                }
                continue;
            }
            let link = self.link_of(run.node);
            if open.as_ref().is_some_and(|(l, ..)| *l != link) {
                close(self, open.take(), out);
            }
            let part = open.get_or_insert((link, run.node, None, String::new()));
            part.3.push_str(&String::from_utf16_lossy(&p.text[run.range.clone()]));
            for line in &p.lines {
                for piece in line.pieces.iter().filter(|piece| piece.run == index && piece.width > 0.0) {
                    let edges = [
                        left + piece.x,
                        top + line.y,
                        left + piece.x + piece.width,
                        top + line.y + line.height,
                    ];
                    part.2 = Some(part.2.map_or(edges, |old| join(old, edges)));
                }
            }
        }
        close(self, open, out);
    }

    /// The border box of each element that has one: left, top, right, bottom.
    pub fn places(&self, root: BoxId) -> HashMap<Id, [f32; 4]> {
        let mut out = HashMap::new();
        let first = &self.layout.boxes[root];
        let mut stack = vec![(root, first.x, first.y)];
        while let Some((id, x, y)) = stack.pop() {
            let b = &self.layout.boxes[id];
            let y = y + self.layout.shift_down(id);
            if let Some(node) = b.node {
                out.insert(node, [x, y, x + b.width, y + b.height]);
            }
            let inside: Vec<BoxId> = match &b.content {
                Content::Blocks(children) | Content::Flex(children) => children.clone(),
                Content::Table(table) => table.cells.iter().map(|c| c.id).chain(table.caption).collect(),
                Content::Lines(p) => p.runs.iter().filter_map(|r| r.atom).collect(),
                _ => Vec::new(),
            };
            for child in inside.into_iter().chain(b.above.iter().copied()) {
                let c = &self.layout.boxes[child];
                stack.push((child, x + c.x, y + c.y));
            }
        }
        out
    }

    // --- Words ---

    /// All places of a text, in the order of the page. Case does not matter.
    pub fn find(&self, root: BoxId, words: &str) -> Vec<Match> {
        let wanted: Vec<u16> = words.to_lowercase().encode_utf16().collect();
        let mut out = Vec::new();
        if wanted.is_empty() {
            return out;
        }
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let b = &self.layout.boxes[id];
            match &b.content {
                Content::Lines(p) => {
                    // Lower case can have another length, so letters that change it are left as they are.
                    let lower = |c: &u16| match char::from_u32(u32::from(*c)) {
                        Some(ch) => {
                            let mut all = ch.to_lowercase();
                            match (all.next(), all.next()) {
                                (Some(one), None) => u16::try_from(one as u32).unwrap_or(*c),
                                _ => *c,
                            }
                        }
                        None => *c,
                    };
                    let text: Vec<u16> = p.text.iter().map(lower).collect();
                    let mut at = 0;
                    while at + wanted.len() <= text.len() {
                        if text[at..at + wanted.len()] == wanted {
                            out.push((id, at..at + wanted.len()));
                            at += wanted.len();
                        } else {
                            at += 1;
                        }
                    }
                    stack.extend(p.runs.iter().rev().filter_map(|r| r.atom));
                }
                Content::Blocks(children) | Content::Flex(children) => stack.extend(children.iter().rev()),
                Content::Table(table) => stack.extend(table.cells.iter().rev().map(|c| c.id)),
                _ => {}
            }
        }
        out
    }

    /// The place of an element on the page: its upper edge.
    pub fn top_of(&self, root: BoxId, element: Id) -> Option<f32> {
        let b = &self.layout.boxes[root];
        self.top_in(root, b.y, &|id, _| self.layout.boxes[id].node == Some(element), element)
    }

    /// The upper edge of the line with a found word.
    pub fn top_of_match(&self, root: BoxId, found: &Match) -> Option<f32> {
        let b = &self.layout.boxes[root];
        let inside = self.top_in(root, b.y, &|id, _| id == found.0, usize::MAX)?;
        let own = &self.layout.boxes[found.0];
        let Content::Lines(p) = &own.content else { return Some(inside) };
        let line = p.lines.iter().find(|l| l.range.contains(&found.1.start));
        Some(inside + own.edge(0) + line.map_or(0.0, |l| l.y))
    }

    fn top_in(&self, id: BoxId, y: f32, is_it: &dyn Fn(BoxId, f32) -> bool, element: Id) -> Option<f32> {
        if is_it(id, y) {
            return Some(y);
        }
        let b = &self.layout.boxes[id];
        let below = |c: BoxId, from: f32| self.top_in(c, from + self.layout.boxes[c].y, is_it, element);
        let found = match &b.content {
            Content::Blocks(children) | Content::Flex(children) => children.iter().find_map(|c| below(*c, y)),
            Content::Table(table) => table.cells.iter().find_map(|c| below(c.id, y)),
            Content::Lines(p) => {
                // An inline element is where its first letter is.
                let run = p.runs.iter().position(|r| {
                    let mut node = Some(r.node);
                    while let Some(n) = node {
                        if n == element {
                            return true;
                        }
                        node = self.document.nodes[n].parent;
                    }
                    false
                });
                let line = run.and_then(|r| p.lines.iter().find(|l| l.pieces.iter().any(|p| p.run == r)));
                line.map(|l| y + b.edge(0) + l.y)
                    .or_else(|| p.runs.iter().filter_map(|r| r.atom).find_map(|c| below(c, y + b.edge(0))))
            }
            _ => None,
        };
        found.or_else(|| b.above.iter().find_map(|c| below(*c, y)))
    }
}
