//! Makes archives and binary XML for tests.

use crate::res::value::kind;
use crate::{crc32, res::Value};

/// A ZIP file with stored entries.
pub(crate) fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let at = out.len() as u32;
        let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for value in [crc32(data), data.len() as u32, data.len() as u32] {
            common.extend(value.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend_from_slice(data);
        central.extend(b"PK\x01\x02\x14\x00");
        central.extend(&common);
        central.extend([0; 10]);
        central.extend(at.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let (at, len, count) = (out.len() as u32, central.len() as u32, files.len() as u16);
    out.extend(central);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(len.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

/// Namespace, resource ID, name, value and text.
type Attribute = (Option<&'static str>, u32, String, Value, Option<String>);

/// An element for [`axml`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Node {
    name: String,
    attributes: Vec<Attribute>,
    children: Vec<Self>,
}

pub const ANDROID: &str = "http://schemas.android.com/apk/res/android";

impl Node {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), ..Self::default() }
    }

    pub fn text(mut self, namespace: Option<&'static str>, id: u32, name: &str, text: &str) -> Self {
        let value = Value { kind: kind::STRING, data: 0 };
        self.attributes.push((namespace, id, name.into(), value, Some(text.into())));
        self
    }

    pub fn int(mut self, id: u32, value: i32) -> Self {
        let value = Value { kind: kind::INT_DEC, data: value as u32 };
        self.attributes.push((Some(ANDROID), id, format!("attr{id:x}"), value, None));
        self
    }

    pub fn child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }
}

/// Texts of a pool. Names with a resource ID come first, as the format wants it.
#[derive(Default)]
struct Pool {
    ids: Vec<u32>,
    texts: Vec<String>,
}

impl Pool {
    fn collect(&mut self, node: &Node) {
        for (_, id, name, ..) in node.attributes.iter().filter(|a| a.1 != 0) {
            if !self.ids.contains(id) {
                self.ids.push(*id);
                self.texts.push(name.clone());
            }
        }
        node.children.iter().for_each(|c| self.collect(c));
    }

    fn index(&mut self, text: &str) -> u32 {
        let known = self.texts.iter().position(|t| t == text);
        known.unwrap_or_else(|| {
            self.texts.push(text.into());
            self.texts.len() - 1
        }) as u32
    }
}

fn chunk(kind: u16, header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    out.extend((8 + header.len() as u16).to_le_bytes());
    out.extend((8 + header.len() as u32 + body.len() as u32).to_le_bytes());
    out.extend(header);
    out.extend(body);
    out
}

fn node_chunks(node: &Node, pool: &mut Pool, out: &mut Vec<u8>) {
    let line = [1u32.to_le_bytes(), u32::MAX.to_le_bytes()].concat();
    let name = pool.index(&node.name);
    let mut body = [u32::MAX.to_le_bytes(), name.to_le_bytes()].concat();
    for value in [20u16, 20, node.attributes.len() as u16, 0, 0, 0] {
        body.extend(value.to_le_bytes());
    }
    for (namespace, _, name, value, text) in &node.attributes {
        let namespace = namespace.map_or(u32::MAX, |n| pool.index(n));
        let text = text.as_ref().map(|t| pool.index(t));
        for v in [namespace, pool.index(name), text.unwrap_or(u32::MAX)] {
            body.extend(v.to_le_bytes());
        }
        body.extend([8, 0, 0, value.kind]);
        body.extend(text.unwrap_or(value.data).to_le_bytes());
    }
    out.extend(chunk(0x102, &line, &body));
    node.children.iter().for_each(|c| node_chunks(c, pool, out));
    let end = [u32::MAX.to_le_bytes(), name.to_le_bytes()].concat();
    out.extend(chunk(0x103, &line, &end));
}

/// Writes binary XML with a UTF-16 pool.
pub(crate) fn axml(root: &Node) -> Vec<u8> {
    let (mut pool, mut nodes) = (Pool::default(), Vec::new());
    pool.collect(root);
    node_chunks(root, &mut pool, &mut nodes);
    let (mut offsets, mut texts) = (Vec::new(), Vec::new());
    for text in &pool.texts {
        offsets.extend((texts.len() as u32).to_le_bytes());
        texts.extend((text.encode_utf16().count() as u16).to_le_bytes());
        texts.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        texts.extend([0, 0]);
    }
    texts.resize(texts.len().next_multiple_of(4), 0);
    let header: Vec<u8> = [pool.texts.len() as u32, 0, 0, 28 + offsets.len() as u32, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let mut body = chunk(1, &header, &[offsets, texts].concat());
    body.extend(chunk(0x180, &[], &pool.ids.iter().flat_map(|id| id.to_le_bytes()).collect::<Vec<_>>()));
    body.extend(nodes);
    chunk(3, &[], &body)
}
