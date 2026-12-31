//! Packs the pages of one piece.

use std::fs::File;

use super::{PIECE, bits};
use crate::pages::page_size;
use crate::words::{self, Room};

/// Parts of a file that are private memory. When a changed page of them is dropped, it is again as in the file. So only the
/// difference is packed, which is often a few words.
pub struct Mapped {
    /// None if the process has no descriptor for it. Then the pages are packed as they are.
    pub file: Option<File>,
    /// The address of each part, its length, and its place in the file.
    pub parts: Vec<(usize, usize, u64)>,
}

pub(super) struct Rooms {
    pub pages: Vec<u8>,
    pub words: Room,
}

/// Pages of one piece that only this process has.
pub(super) struct Own {
    /// The number of the range that it lies in.
    pub range: usize,
    pub base: usize,
    pub pages: u16,
}

pub(super) struct Packer<'a> {
    pub mapped: &'a [Mapped],
    pub dead: Dead<'a>,
    /// Room for a page of a file.
    pub before: Vec<u8>,
}

pub(super) struct Packed {
    pub pages: u16,
    pub differences: u16,
    pub bytes: Box<[u8]>,
}

impl Packer<'_> {
    /// Packs the pages of a piece, which can only be read now. None if they do not get smaller.
    pub fn pack(&mut self, own: &Own, rooms: &mut Rooms) -> Option<Packed> {
        let page = page_size();
        let (mut pages, mut differences, mut used) = (0u16, 0u16, 0);
        for i in bits(own.pages) {
            let at = own.base + i * page;
            let to = &mut rooms.pages[used..used + page];
            // SAFETY: the page lies in a part, which can be read, and nobody can write to it now.
            to.copy_from_slice(unsafe { std::slice::from_raw_parts(at as *const u8, page) });
            self.dead.clear(at, to);
            let place = self.mapped.iter().find_map(|mapped| Some((mapped, mapped.place(at)?)));
            if let Some((mapped, offset)) = place {
                if mapped.read(offset, &mut self.before) {
                    change_by(&mut self.before, to);
                    if is_small_change(&self.before) {
                        to.copy_from_slice(&self.before);
                        differences |= 1 << i;
                    }
                }
            } else if is_empty(to) {
                // Only a page without a file comes back like that.
                continue;
            }
            pages |= 1 << i;
            used += page;
        }
        if used == 0 {
            return Some(Packed { pages, differences, bytes: Box::default() });
        }
        let mut bytes = Vec::with_capacity(used);
        words::pack(&rooms.pages[..used], &mut bytes, used / 8 * 7, &mut rooms.words).then(|| Packed {
            pages,
            differences,
            bytes: bytes.as_slice().into(),
        })
    }
}

/// What is left of a list of bytes that nobody needs.
pub(super) struct Dead<'a>(pub &'a [(usize, usize)]);

impl Dead<'_> {
    /// Writes zeros over the dead bytes in a copy of a page. The pages come in order.
    fn clear(&mut self, at: usize, copy: &mut [u8]) {
        let end = at + copy.len();
        while let Some((_, rest)) = self.0.split_first().filter(|((start, len), _)| start + len <= at) {
            self.0 = rest;
        }
        for &(start, len) in self.0.iter().take_while(|(start, _)| *start < end) {
            copy[start.max(at) - at..(start + len).min(end) - at].fill(0);
        }
    }
}

impl Mapped {
    pub fn has_some_of(&self, start: usize, end: usize) -> bool {
        self.parts.iter().any(|(at, len, _)| *at < end && start < (at + len).next_multiple_of(page_size()))
    }

    /// The place of a page in the file.
    fn place(&self, page: usize) -> Option<u64> {
        let (at, _, offset) = self.parts.iter().find(|(at, len, _)| (*at..at + len).contains(&page))?;
        Some(offset + (page - at) as u64)
    }

    /// Reads how a page was before somebody has changed it.
    fn read(&self, offset: u64, out: &mut [u8]) -> bool {
        let Some(file) = &self.file else { return false };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::unix::fs::FileExt;
            let mut done = 0;
            while done < out.len() {
                match file.read_at(&mut out[done..], offset + done as u64) {
                    // Behind its end a mapped file has zeros.
                    Ok(0) => {
                        out[done..].fill(0);
                        return true;
                    }
                    Ok(n) => done += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
            true
        }
        // Elsewhere a dropped page does not become that of the file again.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = (file, offset, out);
            false
        }
    }
}

/// Makes a difference from two contents, or one content from the other and the difference.
pub(super) fn change_by(contents: &mut [u8], other: &[u8]) {
    contents.iter_mut().zip(other).for_each(|(a, b)| *a ^= b);
}

/// Whether most of the contents are as before. Otherwise the difference is only noise.
fn is_small_change(difference: &[u8]) -> bool {
    let words = difference.as_chunks::<4>().0;
    words.iter().filter(|word| **word != [0; 4]).count() < words.len() / 4
}

fn is_empty(page: &[u8]) -> bool {
    page.chunks(256).all(|part| part.iter().fold(0, |all, b| all | b) == 0)
}

