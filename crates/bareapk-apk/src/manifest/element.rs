//! The elements of a manifest, with their attributes resolved through the resources of the app.

use std::sync::Arc;

use crate::res::xml::{Document, Event, Parser};
use crate::res::{AssetManager, Cookie, Selected, Value, kind};
use crate::{Error, Result};

const WHAT: &str = "manifest";
/// Deeper than any real manifest. It stops a damaged one from using all memory.
const DEPTH: usize = 64;

/// An attribute after its references were followed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attribute {
    /// The resource ID of the name. 0 for attributes of the package tag and of unknown namespaces.
    pub id: u32,
    pub name: String,
    pub value: Value,
    /// The text of a string value.
    pub text: Option<String>,
    /// The resource that the manifest names, or 0 when it has the value itself.
    pub resource: u32,
}

/// The attributes of an element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attributes(Vec<Attribute>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attributes: Attributes,
    pub children: Vec<Self>,
    pub line: u32,
}

impl Attributes {
    pub fn get(&self, id: u32) -> Option<&Attribute> {
        self.0.iter().find(|a| a.id == id && id != 0)
    }

    /// An attribute without a resource ID, such as `package` or `split`.
    pub fn plain(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|a| a.id == 0 && a.name == name)?.text.as_deref()
    }

    pub fn has(&self, id: u32) -> bool {
        self.get(id).is_some()
    }

    /// The text of a string, or a number written as text.
    pub fn text(&self, id: u32) -> Option<String> {
        let attribute = self.get(id)?;
        attribute
            .text
            .clone()
            .or_else(|| attribute.value.to_text().filter(|_| !attribute.value.is_reference()))
    }

    /// A text that is in the manifest itself. The platform does not accept a reference for names.
    pub fn name(&self, id: u32) -> Option<&str> {
        let attribute = self.get(id)?;
        attribute.text.as_deref().filter(|text| !text.is_empty())
    }

    pub fn bool(&self, id: u32) -> Option<bool> {
        let attribute = self.get(id)?;
        if attribute.value.is_int() {
            return Some(attribute.value.data != 0);
        }
        match attribute.text.as_deref()? {
            "true" | "TRUE" | "True" | "1" => Some(true),
            "false" | "FALSE" | "False" | "0" => Some(false),
            _ => None,
        }
    }

    pub fn int(&self, id: u32) -> Option<i32> {
        let attribute = self.get(id)?;
        if attribute.value.is_int() {
            return Some(attribute.value.data as i32);
        }
        let text = attribute.text.as_deref()?.trim();
        match text.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok().map(|n| n as i32),
            None => text.parse().ok(),
        }
    }

    pub fn float(&self, id: u32) -> Option<f32> {
        let attribute = self.get(id)?;
        match attribute.value.kind {
            kind::FLOAT => Some(f32::from_bits(attribute.value.data)),
            _ if attribute.value.is_int() => Some(attribute.value.data as i32 as f32),
            _ => attribute.text.as_deref()?.trim().parse().ok(),
        }
    }

    /// The resource that an attribute names, 0 for none.
    pub fn resource(&self, id: u32) -> u32 {
        self.get(id).map_or(0, |a| a.resource)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Attribute> {
        self.0.iter()
    }

    /// Takes the attributes of another element for those that this one does not have.
    pub(super) fn inherit(&mut self, from: &Self, except: &[u32]) {
        let new: Vec<_> =
            from.0.iter().filter(|a| !self.has(a.id) && !except.contains(&a.id)).cloned().collect();
        self.0.extend(new);
    }
}

impl From<Vec<Attribute>> for Attributes {
    fn from(list: Vec<Attribute>) -> Self {
        Self(list)
    }
}

/// An element that a program describes, for [`Manifest::from_element`](super::Manifest::from_element) and [`xml`](crate::write::xml).
impl Element {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    fn with(mut self, id: u32, name: &str, value: Value, text: Option<&str>, resource: u32) -> Self {
        let (name, text) = (name.to_owned(), text.map(str::to_owned));
        self.attributes.0.push(Attribute { id, name, value, text, resource });
        self
    }

    /// An attribute without a resource ID, such as `package`.
    pub fn with_plain(self, name: &str, text: &str) -> Self {
        self.with_text(0, name, text)
    }

    pub fn with_text(self, id: u32, name: &str, text: &str) -> Self {
        self.with(id, name, Value { kind: kind::STRING, data: 0 }, Some(text), 0)
    }

    pub fn with_int(self, id: u32, name: &str, value: i32) -> Self {
        self.with(id, name, Value { kind: kind::INT_DEC, data: value as u32 }, None, 0)
    }

    pub fn with_bool(self, id: u32, name: &str, value: bool) -> Self {
        let data = if value { u32::MAX } else { 0 };
        self.with(id, name, Value { kind: kind::INT_BOOLEAN, data }, None, 0)
    }

    /// An attribute of any other kind.
    pub fn with_value(self, id: u32, name: &str, value: Value) -> Self {
        self.with(id, name, value, None, 0)
    }

    /// An attribute that names a resource. `text` is what the resource has, if that is a text.
    pub fn with_resource(self, id: u32, name: &str, resource: u32, text: Option<&str>) -> Self {
        let value =
            if text.is_some() { Value { kind: kind::STRING, data: 0 } } else { Value::reference(resource) };
        self.with(id, name, value, text, resource)
    }

    pub fn with_child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }
}

impl Element {
    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |c| c.name == name)
    }

    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Reads `AndroidManifest.xml` of an APK in the list of the asset manager.
    pub fn read(assets: &mut AssetManager, cookie: Cookie) -> Result<Self> {
        let file = assets.open_in(cookie, "AndroidManifest.xml")?;
        let document = Arc::new(Document::with_refs(file.data, assets.refs(cookie))?);
        Self::from_document(&document, assets, cookie)
    }

    pub fn from_document(
        document: &Arc<Document>,
        assets: &mut AssetManager,
        cookie: Cookie,
    ) -> Result<Self> {
        let mut parser = document.parse();
        let mut open: Vec<Self> = Vec::new();
        loop {
            match parser.next_event()? {
                Event::StartTag => {
                    if open.len() >= DEPTH {
                        return Err(Error::malformed(WHAT, "its elements are nested too deeply"));
                    }
                    open.push(Self {
                        name: parser.name().unwrap_or_default(),
                        attributes: attributes(&parser, assets, cookie),
                        children: Vec::new(),
                        line: parser.line().unwrap_or_default(),
                    });
                }
                Event::EndTag => {
                    let Some(done) = open.pop() else { continue };
                    match open.last_mut() {
                        Some(parent) => parent.children.push(done),
                        None => return Ok(done),
                    }
                }
                Event::EndDocument => return Err(Error::malformed(WHAT, "it ends inside of an element")),
                _ => {}
            }
        }
    }
}

fn attributes(parser: &Parser, assets: &mut AssetManager, cookie: Cookie) -> Attributes {
    let pool = parser.document().pool();
    let mut out = Vec::with_capacity(parser.attribute_count());
    for n in 0..parser.attribute_count() {
        let Some(raw) = parser.attribute(n) else { continue };
        let resource = if raw.value.is_reference() { raw.value.data } else { 0 };
        let mut selected = Selected { value: raw.value, cookie: Some(cookie), ..Selected::default() };
        // A reference to a resource that does not exist keeps the last value that was found.
        let _ = assets.resolve(&mut selected);
        let text = if selected.value.kind != kind::STRING {
            None
        } else if resource == 0 {
            pool.get(selected.value.data)
        } else {
            assets.text(&selected)
        };
        let name = raw.name.and_then(|name| pool.get(name)).unwrap_or_default();
        out.push(Attribute { id: parser.attribute_id(n), name, value: selected.value, text, resource });
    }
    Attributes(out)
}
