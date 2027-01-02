//! Makes APKs: a ZIP file, a manifest and a resource table that the reading parts of this crate understand, and a signature.
//!
//! It is for small packages that a program describes itself. A tool for developers has more: several configurations of a resource,
//! compression and other schemes of signatures.

mod signer;
mod table;
#[cfg(test)]
mod tests;
mod xml;

pub use signer::Signer;
pub use table::{Content, Resource, resources};
pub use xml::xml;

use crate::crc32;

/// The platform maps files of an APK that are not compressed, so each one begins at a multiple of this.
const STEP: usize = 4;

/// Makes a ZIP file with files that are not compressed.
pub fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let at = out.len();
        // The version of ZIP, no flags, no compression, and the oldest date that the format has.
        let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
        for value in [crc32(data), data.len() as u32, data.len() as u32] {
            common.extend(value.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        let begin = out.len() + 2 + name.len();
        let more = begin.next_multiple_of(STEP) - begin;
        out.extend((more as u16).to_le_bytes());
        out.extend(name.as_bytes());
        out.resize(out.len() + more, 0);
        out.extend_from_slice(data);
        central.extend(b"PK\x01\x02\x14\x00");
        central.extend(&common);
        // No further data, comment, disk or attributes.
        central.extend([0; 12]);
        central.extend((at as u32).to_le_bytes());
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

/// A part of a resource file: its kind, the rest of its header, and what it has in it.
fn chunk(kind: u16, header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    out.extend((8 + header.len() as u16).to_le_bytes());
    out.extend((8 + header.len() as u32 + body.len() as u32).to_le_bytes());
    out.extend(header);
    out.extend(body);
    out
}

fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Texts that others name by their number.
#[derive(Default)]
struct Pool(Vec<String>);

impl Pool {
    fn index(&mut self, text: &str) -> u32 {
        let known = self.0.iter().position(|known| known == text);
        known.unwrap_or_else(|| {
            self.0.push(text.to_owned());
            self.0.len() - 1
        }) as u32
    }

    /// The pool in UTF-16.
    fn chunk(&self) -> Vec<u8> {
        const KIND: u16 = 1;
        const HEADER: u32 = 28;
        let (mut offsets, mut texts) = (Vec::new(), Vec::new());
        for text in &self.0 {
            offsets.extend((texts.len() as u32).to_le_bytes());
            let len = text.encode_utf16().count() as u32;
            if len > 0x7fff {
                texts.extend(((len >> 16) as u16 | 0x8000).to_le_bytes());
            }
            texts.extend((len as u16).to_le_bytes());
            texts.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            texts.extend([0, 0]);
        }
        texts.resize(texts.len().next_multiple_of(4), 0);
        let header = words(&[self.0.len() as u32, 0, 0, HEADER + offsets.len() as u32, 0]);
        chunk(KIND, &header, &[offsets, texts].concat())
    }
}
