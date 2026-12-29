//! Binary XML: the form in which an APK has its manifest, layouts and drawables.

use std::sync::Arc;

use bytes::Bytes;

use super::chunk::{self, Chunk};
use super::dynamic::DynamicRefs;
use super::pool::StringPool;
use super::value::Value;
use crate::{Error, Result, le};

const WHAT: &str = "binary XML";
const NONE: u32 = u32::MAX;

/// A file, checked and ready for parsers.
#[derive(Clone, Debug)]
pub struct Document {
    data: Bytes,
    pool: StringPool,
    /// Resource IDs of the attributes whose names are the first texts of the pool.
    ids: Vec<u32>,
    first: usize,
    end: usize,
    refs: Option<Arc<DynamicRefs>>,
}

/// What a [`Parser`] stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    StartDocument,
    EndDocument,
    StartNamespace,
    EndNamespace,
    StartTag,
    EndTag,
    Text,
}

/// An attribute of a tag. The numbers are indexes of the string pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub namespace: Option<u32>,
    pub name: Option<u32>,
    /// The text in the source, when the compiler kept it.
    pub raw: Option<u32>,
    pub value: Value,
}

/// Goes through a document from its start to its end.
#[derive(Clone, Debug)]
pub struct Parser {
    document: Arc<Document>,
    event: Event,
    at: usize,
    /// The resource that the document came from, or 0.
    pub source: u32,
}

impl Document {
    pub fn new(data: Bytes) -> Result<Self> {
        Self::with_refs(data, None)
    }

    /// `refs` belongs to the package that the file comes from.
    pub fn with_refs(data: Bytes, refs: Option<Arc<DynamicRefs>>) -> Result<Self> {
        let bad = |detail: &str| Error::malformed(WHAT, detail);
        // The size in the header may be smaller than the file, and some packers write a wrong type there.
        let root = Chunk::read(&data, 0, data.len()).ok_or_else(|| bad("header is cut off"))?;
        if root.kind != chunk::XML && root.kind != 0 {
            return Err(bad(&format!("the file starts with chunk {:#06x}", root.kind)));
        }
        let mut out = Self {
            pool: StringPool::default(),
            ids: Vec::new(),
            first: root.end(),
            end: root.end(),
            refs,
            data: data.clone(),
        };
        for child in root.children(&data) {
            match child.kind {
                chunk::STRING_POOL if out.pool.is_empty() => out.pool = StringPool::read(&data, &child)?,
                chunk::XML_RESOURCE_MAP => {
                    let ids = data.get(child.body()..child.end()).unwrap_or_default();
                    out.ids = ids.as_chunks::<4>().0.iter().map(|id| u32::from_le_bytes(*id)).collect();
                }
                chunk::XML_FIRST_NODE..=chunk::XML_LAST_NODE => {
                    out.first = child.at;
                    return Ok(out);
                }
                _ => {}
            }
        }
        Err(bad("it has no root element"))
    }

    pub fn pool(&self) -> &StringPool {
        &self.pool
    }

    /// A parser before the first event. It keeps the document.
    pub fn parse(self: &Arc<Self>) -> Parser {
        Parser { document: self.clone(), event: Event::StartDocument, at: 0, source: 0 }
    }
}

impl Parser {
    pub fn document(&self) -> &Arc<Document> {
        &self.document
    }

    pub fn event(&self) -> Event {
        self.event
    }

    /// Goes to the next event. Chunks of unknown types are left out.
    pub fn next_event(&mut self) -> Result<Event> {
        let doc = &self.document;
        let mut at = match self.event {
            Event::EndDocument => return Ok(Event::EndDocument),
            Event::StartDocument => doc.first,
            _ => match Chunk::read(&doc.data, self.at, doc.end) {
                Some(chunk) => chunk.end(),
                None => doc.end,
            },
        };
        while at < doc.end {
            let bad = || Error::malformed(WHAT, format!("the node at {at} is damaged"));
            let node = Chunk::read(&doc.data, at, doc.end).ok_or_else(bad)?;
            let (event, least) = match node.kind {
                0x100 => (Event::StartNamespace, 8),
                0x101 => (Event::EndNamespace, 8),
                0x102 => (Event::StartTag, 20),
                0x103 => (Event::EndTag, 8),
                0x104 => (Event::Text, 4),
                _ => {
                    at = node.end();
                    continue;
                }
            };
            if node.header_len < 16 || node.len - node.header_len < least {
                return Err(bad());
            }
            if event == Event::StartTag {
                let field = |o| usize::from(le::u16(&doc.data, node.body() + o).unwrap_or_default());
                let (start, size, count) = (field(8), field(10), field(12));
                if count > 0 && (size < 20 || start + size * count > node.len - node.header_len) {
                    return Err(bad());
                }
            }
            (self.at, self.event) = (at, event);
            return Ok(event);
        }
        self.event = Event::EndDocument;
        Ok(self.event)
    }

    fn body(&self) -> usize {
        self.at + usize::from(le::u16(&self.document.data, self.at + 2).unwrap_or_default())
    }

    fn index(&self, offset: usize) -> Option<u32> {
        le::u32(&self.document.data, self.body() + offset).filter(|n| *n != NONE)
    }

    fn on(&self, events: &[Event]) -> bool {
        events.contains(&self.event)
    }

    /// Line in the source file.
    pub fn line(&self) -> Option<u32> {
        if self.on(&[Event::StartDocument, Event::EndDocument]) {
            return None;
        }
        le::u32(&self.document.data, self.at + 8)
    }

    pub fn comment_index(&self) -> Option<u32> {
        if self.on(&[Event::StartDocument, Event::EndDocument]) {
            return None;
        }
        le::u32(&self.document.data, self.at + 12).filter(|n| *n != NONE)
    }

    /// Index of the namespace of a tag, or of the URI of a namespace event.
    pub fn namespace_index(&self) -> Option<u32> {
        match self.event {
            Event::StartTag | Event::EndTag => self.index(0),
            Event::StartNamespace | Event::EndNamespace => self.index(4),
            _ => None,
        }
    }

    /// Index of the name of a tag, or of the prefix of a namespace event.
    pub fn name_index(&self) -> Option<u32> {
        match self.event {
            Event::StartTag | Event::EndTag => self.index(4),
            Event::StartNamespace | Event::EndNamespace => self.index(0),
            _ => None,
        }
    }

    pub fn text_index(&self) -> Option<u32> {
        if self.event == Event::Text { self.index(0) } else { None }
    }

    pub fn name(&self) -> Option<String> {
        self.document.pool.get(self.name_index()?)
    }

    pub fn namespace(&self) -> Option<String> {
        self.document.pool.get(self.namespace_index()?)
    }

    pub fn text(&self) -> Option<String> {
        self.document.pool.get(self.text_index()?)
    }

    fn tag_field(&self, offset: usize) -> usize {
        if self.event != Event::StartTag {
            return 0;
        }
        le::u16(&self.document.data, self.body() + offset).unwrap_or_default().into()
    }

    pub fn attribute_count(&self) -> usize {
        self.tag_field(12)
    }

    pub fn attribute(&self, n: usize) -> Option<Attribute> {
        if n >= self.attribute_count() {
            return None;
        }
        let at = self.body() + self.tag_field(8) + n * self.tag_field(10);
        let index = |offset| le::u32(&self.document.data, at + offset).filter(|n| *n != NONE);
        let value = Value::read(&self.document.data, at + 12)?;
        let value = self.document.refs.as_ref().map_or(Some(value), |refs| refs.resolve(value))?;
        Some(Attribute { namespace: index(0), name: index(4), raw: index(8), value })
    }

    /// The resource ID of the name of an attribute, for example of `android:id`. 0 when it has none.
    pub fn attribute_id(&self, n: usize) -> u32 {
        let name = self.attribute(n).and_then(|a| a.name);
        let id = name.and_then(|name| self.document.ids.get(name as usize)).copied().unwrap_or_default();
        self.document.refs.as_ref().map_or(Some(id), |refs| refs.resolve_id(id)).unwrap_or_default()
    }

    /// Position of an attribute with a namespace and a name.
    pub fn find_attribute(&self, namespace: Option<&str>, name: &str) -> Option<usize> {
        let pool = &self.document.pool;
        (0..self.attribute_count()).find(|n| {
            self.attribute(*n).is_some_and(|a| {
                a.name.and_then(|i| pool.get(i)).as_deref() == Some(name)
                    && a.namespace.and_then(|i| pool.get(i)).as_deref() == namespace
            })
        })
    }

    /// Position of the attribute whose name has this resource ID.
    pub fn find_attribute_id(&self, id: u32) -> Option<usize> {
        (0..self.attribute_count()).find(|n| self.attribute_id(*n) == id)
    }

    /// Positions of `id`, `class` and `style`, which have no namespace. The file counts them from 1.
    pub fn id_position(&self) -> Option<usize> {
        self.tag_field(14).checked_sub(1)
    }

    pub fn class_position(&self) -> Option<usize> {
        self.tag_field(16).checked_sub(1)
    }

    pub fn style_position(&self) -> Option<usize> {
        self.tag_field(18).checked_sub(1)
    }

    /// The text of an attribute: from the source if the compiler kept it, else made from its value.
    pub fn attribute_text(&self, n: usize) -> Option<String> {
        let attribute = self.attribute(n)?;
        if attribute.value.kind == super::value::kind::STRING {
            return self.document.pool.get(attribute.value.data);
        }
        let raw = attribute.raw.and_then(|raw| self.document.pool.get(raw));
        raw.or_else(|| attribute.value.to_text())
    }
}
