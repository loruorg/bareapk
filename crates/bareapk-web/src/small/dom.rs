//! The tree of a document, and the HTML parser that makes it.

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::rc::Rc;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, LocalName, ParseOpts, QualName, local_name, ns};

/// The place of a node in its document.
pub type Id = usize;

pub enum Kind {
    Document,
    Element(Element),
    Text(String),
    /// Comments and other things that nobody sees.
    Other,
}

pub struct Element {
    pub name: LocalName,
    /// False for parts of pictures and formulas.
    pub is_html: bool,
    pub attributes: Vec<(LocalName, String)>,
}

pub struct Node {
    pub kind: Kind,
    pub parent: Option<Id>,
    pub children: Vec<Id>,
}

/// A document without scripts. Nodes are never removed from the list, only from the tree.
pub struct Document {
    pub nodes: Vec<Node>,
    /// The page has no or an old type, so browsers treat it as they did in the nineties.
    pub is_quirky: bool,
}

impl Element {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(n, _)| **n == *name).map(|(_, v)| v.as_str())
    }
}

impl Document {
    pub const ROOT: Id = 0;

    pub fn parse(text: &str) -> Document {
        let sink = Sink { nodes: RefCell::new(vec![blank(Kind::Document)]), is_quirky: RefCell::new(false) };
        html5ever::parse_document(sink, ParseOpts::default()).one(StrTendril::from(text))
    }

    pub fn element(&self, id: Id) -> Option<&Element> {
        match &self.nodes[id].kind {
            Kind::Element(element) => Some(element),
            _ => None,
        }
    }

    /// The name of an element of HTML, or an empty text.
    pub fn name(&self, id: Id) -> &str {
        self.element(id).filter(|e| e.is_html).map_or("", |e| &e.name)
    }

    pub fn attribute(&self, id: Id, name: &str) -> Option<&str> {
        self.element(id)?.attribute(name)
    }

    /// All nodes of the tree below one, in the order of the document.
    pub fn below(&self, id: Id) -> Vec<Id> {
        let mut out = Vec::new();
        let mut stack: Vec<Id> = self.nodes[id].children.iter().rev().copied().collect();
        while let Some(next) = stack.pop() {
            out.push(next);
            stack.extend(self.nodes[next].children.iter().rev());
        }
        out
    }

    pub fn find(&self, name: &str) -> Option<Id> {
        self.below(Self::ROOT).into_iter().find(|id| self.name(*id) == name)
    }

    /// All text below a node.
    pub fn text(&self, id: Id) -> String {
        let mut out = String::new();
        if let Kind::Text(text) = &self.nodes[id].kind {
            out.push_str(text);
        }
        for below in self.below(id) {
            if let Kind::Text(text) = &self.nodes[below].kind {
                out.push_str(text);
            }
        }
        out
    }

    pub fn title(&self) -> Option<String> {
        let words = self.text(self.find("title")?);
        Some(words.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// The element itself or the nearest one around it with a name.
    pub fn closest(&self, mut id: Id, name: &str) -> Option<Id> {
        loop {
            if self.name(id) == name {
                return Some(id);
            }
            id = self.nodes[id].parent?;
        }
    }

    /// Elements before this one with the same parent, the nearest first.
    pub fn earlier_siblings(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        let siblings = self.nodes[id].parent.map_or(&[][..], |p| &self.nodes[p].children);
        let at = siblings.iter().position(|s| *s == id).unwrap_or(0);
        siblings[..at].iter().rev().copied().filter(|s| self.element(*s).is_some())
    }

    pub fn later_siblings(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        let siblings = self.nodes[id].parent.map_or(&[][..], |p| &self.nodes[p].children);
        let at = siblings.iter().position(|s| *s == id).map_or(siblings.len(), |at| at + 1);
        siblings[at..].iter().copied().filter(|s| self.element(*s).is_some())
    }
}

fn blank(kind: Kind) -> Node {
    Node { kind, parent: None, children: Vec::new() }
}

/// Takes the orders of the parser. It keeps the name of each element beside it, because the parser asks for that often.
struct Sink {
    nodes: RefCell<Vec<Node>>,
    is_quirky: RefCell<bool>,
}

#[derive(Clone)]
struct Handle {
    id: Id,
    name: Rc<QualName>,
}

impl Sink {
    fn add(&self, kind: Kind) -> Id {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(blank(kind));
        nodes.len() - 1
    }

    fn detach(&self, id: Id) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(parent) = nodes[id].parent.take() {
            nodes[parent].children.retain(|c| *c != id);
        }
    }

    /// Puts a node or a text at a place among the children. Texts that touch become one.
    fn insert(&self, parent: Id, at: usize, new: NodeOrText<Handle>) {
        match new {
            NodeOrText::AppendNode(node) => {
                self.detach(node.id);
                let mut nodes = self.nodes.borrow_mut();
                let at = at.min(nodes[parent].children.len());
                nodes[parent].children.insert(at, node.id);
                nodes[node.id].parent = Some(parent);
            }
            NodeOrText::AppendText(text) => {
                let before =
                    at.checked_sub(1).and_then(|i| self.nodes.borrow()[parent].children.get(i).copied());
                if let Some(before) = before
                    && let Kind::Text(old) = &mut self.nodes.borrow_mut()[before].kind
                {
                    old.push_str(&text);
                    return;
                }
                let id = self.add(Kind::Text(text.to_string()));
                let mut nodes = self.nodes.borrow_mut();
                nodes[parent].children.insert(at, id);
                nodes[id].parent = Some(parent);
            }
        }
    }

    fn other(&self) -> Handle {
        Handle { id: self.add(Kind::Other), name: Rc::new(QualName::new(None, ns!(), local_name!(""))) }
    }
}

impl TreeSink for Sink {
    type Handle = Handle;
    type Output = Document;
    type ElemName<'a> = &'a QualName;

    fn finish(self) -> Document {
        Document { nodes: self.nodes.into_inner(), is_quirky: self.is_quirky.into_inner() }
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> Handle {
        Handle { id: Document::ROOT, name: Rc::new(QualName::new(None, ns!(), local_name!(""))) }
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> &'a QualName {
        &target.name
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> Handle {
        let attributes = attrs.into_iter().map(|a| (a.name.local, a.value.to_string())).collect();
        let element = Element { name: name.local.clone(), is_html: name.ns == ns!(html), attributes };
        Handle { id: self.add(Kind::Element(element)), name: Rc::new(name) }
    }

    fn create_comment(&self, _: StrTendril) -> Handle {
        self.other()
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Handle {
        self.other()
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        let end = self.nodes.borrow()[parent.id].children.len();
        self.insert(parent.id, end, child);
    }

    fn append_based_on_parent_node(&self, element: &Handle, before: &Handle, child: NodeOrText<Handle>) {
        let has_parent = self.nodes.borrow()[element.id].parent.is_some();
        if has_parent { self.append_before_sibling(element, child) } else { self.append(before, child) }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Handle) -> Handle {
        target.clone()
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        x.id == y.id
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        *self.is_quirky.borrow_mut() = mode == QuirksMode::Quirks;
    }

    fn append_before_sibling(&self, sibling: &Handle, new: NodeOrText<Handle>) {
        let place = |nodes: Ref<Vec<Node>>| {
            let parent = nodes[sibling.id].parent?;
            Some((parent, nodes[parent].children.iter().position(|c| *c == sibling.id)?))
        };
        if let Some((parent, at)) = place(self.nodes.borrow()) {
            self.insert(parent, at, new);
        }
    }

    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        if let Kind::Element(element) = &mut self.nodes.borrow_mut()[target.id].kind {
            for new in attrs {
                if element.attribute(&new.name.local).is_none() {
                    element.attributes.push((new.name.local, new.value.to_string()));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Handle) {
        self.detach(target.id);
    }

    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        let moved = std::mem::take(&mut self.nodes.borrow_mut()[node.id].children);
        let mut nodes = self.nodes.borrow_mut();
        for child in &moved {
            nodes[*child].parent = Some(new_parent.id);
        }
        nodes[new_parent.id].children.extend(moved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(d: &Document, id: Id) -> String {
        match &d.nodes[id].kind {
            Kind::Text(text) => format!("{:?}", text.trim()),
            Kind::Other => String::new(),
            _ => {
                let inner: Vec<String> = d.nodes[id].children.iter().map(|c| outline(d, *c)).collect();
                format!("{}({})", d.name(id), inner.join(","))
            }
        }
    }

    #[test]
    fn broken_html_is_repaired_as_browsers_do() {
        let d = Document::parse("<title> a \n b</title><p>one<p>two <b>x<i>y</b>z</i><table>out<tr><td>in");
        let body = d.find("body").unwrap();
        assert_eq!(
            outline(&d, body),
            r#"body(p("one"),p("two",b("x",i("y")),i("z"),"out",table(tbody(tr(td("in"))))))"#
        );
        assert_eq!(d.title().as_deref(), Some("a b"));
        assert!(d.is_quirky && !Document::parse("<!doctype html><p>").is_quirky);
    }

    #[test]
    fn siblings_and_parents() {
        let d = Document::parse("<!doctype html><ul><li>1</li> <li id=x>2</li><li>3</li></ul>");
        let two = d.below(0).into_iter().find(|n| d.attribute(*n, "id") == Some("x")).unwrap();
        assert_eq!(d.earlier_siblings(two).map(|n| d.text(n)).collect::<String>(), "1");
        assert_eq!(d.later_siblings(two).map(|n| d.text(n)).collect::<String>(), "3");
        assert!(d.closest(two, "ul").is_some() && d.closest(two, "ol").is_none());
    }
}
