//! The write-ahead log: new pages go to its end, and move to the database file later. Readers go on with the pages that
//! they saw at their start.

use std::collections::HashMap;
use std::sync::Arc;

use super::{put_u32, u32_at};
use crate::error::Result;
use crate::vfs::{File, random};

const HEADER: usize = 32;
const FRAME: usize = 24;
const MAGIC: u32 = 0x377f_0682;
const VERSION: u32 = 3_007_000;

/// The state of the log. Connections of the process share it, so there is no file for the index.
pub(crate) struct Wal {
    file: Arc<dyn File>,
    page_size: usize,
    big_endian: bool,
    salt: [u32; 2],
    sequence: u32,
    sum: [u32; 2],
    /// The last frame of a complete change.
    pub last: u32,
    /// Pages of the database after that change.
    pub page_count: u32,
    /// Frames that are in the database file already.
    pub copied: u32,
    /// For each page its frames, in order.
    index: HashMap<u32, Vec<u32>>,
    /// Connections that read, each with the last frame that it sees. 0 means only the database file.
    pub readers: HashMap<u64, u32>,
    has_header: bool,
}

fn sum(big_endian: bool, mut s: [u32; 2], data: &[u8]) -> [u32; 2] {
    for pair in data.as_chunks::<8>().0 {
        let word = |b: [u8; 4]| if big_endian { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
        let (a, b) = ([pair[0], pair[1], pair[2], pair[3]], [pair[4], pair[5], pair[6], pair[7]]);
        s[0] = s[0].wrapping_add(word(a)).wrapping_add(s[1]);
        s[1] = s[1].wrapping_add(word(b)).wrapping_add(s[0]);
    }
    s
}

impl Wal {
    /// Reads what a log has. A new or broken one is empty.
    pub fn open(file: Arc<dyn File>, page_size: usize) -> Result<Wal> {
        let mut wal = Wal {
            file,
            page_size,
            big_endian: false,
            salt: [random() as u32, random() as u32],
            sequence: 0,
            sum: [0; 2],
            last: 0,
            page_count: 0,
            copied: 0,
            index: HashMap::new(),
            readers: HashMap::new(),
            has_header: false,
        };
        wal.recover()?;
        Ok(wal)
    }

    fn recover(&mut self) -> Result<()> {
        let mut header = [0; HEADER];
        if self.file.read(0, &mut header)? != HEADER {
            return Ok(());
        }
        let magic = u32_at(&header, 0);
        if magic & !1 != MAGIC || u32_at(&header, 8) as usize != self.page_size {
            return Ok(());
        }
        let big_endian = magic & 1 == 1;
        let own = sum(big_endian, [0; 2], &header[..24]);
        if own != [u32_at(&header, 24), u32_at(&header, 28)] || u32_at(&header, 4) != VERSION {
            return Ok(());
        }
        self.big_endian = big_endian;
        self.sequence = u32_at(&header, 12);
        self.salt = [u32_at(&header, 16), u32_at(&header, 20)];
        self.sum = own;
        self.has_header = true;
        let mut frame = vec![0; FRAME + self.page_size];
        let mut running = own;
        let mut waiting = Vec::new();
        for number in 1.. {
            if self.file.read(self.place(number), &mut frame)? != frame.len() {
                break;
            }
            let (page, count) = (u32_at(&frame, 0), u32_at(&frame, 4));
            if [u32_at(&frame, 8), u32_at(&frame, 12)] != self.salt || page == 0 {
                break;
            }
            running = sum(big_endian, sum(big_endian, running, &frame[..8]), &frame[FRAME..]);
            if running != [u32_at(&frame, 16), u32_at(&frame, 20)] {
                break;
            }
            waiting.push((page, number));
            if count != 0 {
                waiting.drain(..).for_each(|(page, n)| self.index.entry(page).or_default().push(n));
                (self.last, self.page_count, self.sum) = (number, count, running);
            }
        }
        Ok(())
    }

    fn place(&self, frame: u32) -> u64 {
        HEADER as u64 + u64::from(frame - 1) * (FRAME + self.page_size) as u64
    }

    /// The frame with a page for a reader that sees up to `last`.
    pub fn find(&self, page: u32, last: u32) -> Option<u32> {
        let frames = self.index.get(&page)?;
        frames[..frames.partition_point(|f| *f <= last)].last().copied()
    }

    /// The file and the place of the page in a frame.
    pub fn page_of(&self, frame: u32) -> (Arc<dyn File>, u64) {
        (self.file.clone(), self.place(frame) + FRAME as u64)
    }

    /// Starts the log again from its beginning, if all of it is in the database file and nobody reads it.
    fn restart(&mut self) -> Result<()> {
        if self.copied < self.last || self.readers.values().any(|last| *last > 0) {
            return Ok(());
        }
        self.index.clear();
        (self.last, self.copied) = (0, 0);
        self.sequence = self.sequence.wrapping_add(1);
        self.salt = [self.salt[0].wrapping_add(1), random() as u32];
        self.has_header = false;
        Ok(())
    }

    /// Adds a change. It counts when its last frame is written.
    pub fn append<'a>(
        &mut self,
        pages: impl ExactSizeIterator<Item = (u32, &'a [u8])>,
        page_count: u32,
        sync: u8,
    ) -> Result<()> {
        if self.last > 0 {
            self.restart()?;
        }
        if !self.has_header {
            let mut header = [0; HEADER];
            put_u32(&mut header, 0, MAGIC | u32::from(self.big_endian));
            put_u32(&mut header, 4, VERSION);
            put_u32(&mut header, 8, self.page_size as u32);
            put_u32(&mut header, 12, self.sequence);
            put_u32(&mut header, 16, self.salt[0]);
            put_u32(&mut header, 20, self.salt[1]);
            self.sum = sum(self.big_endian, [0; 2], &header[..24]);
            put_u32(&mut header, 24, self.sum[0]);
            put_u32(&mut header, 28, self.sum[1]);
            self.file.write(0, &header)?;
            // After a crash, frames of the last round must not follow this header.
            if sync > 0 {
                self.file.sync()?;
            }
            self.has_header = true;
        }
        let total = pages.len();
        let mut running = self.sum;
        let mut number = self.last;
        let mut numbers = Vec::with_capacity(total);
        let mut out = Vec::with_capacity((total * (FRAME + self.page_size)).min(2 << 20));
        let mut at = self.place(number + 1);
        for (i, (page, data)) in pages.enumerate() {
            number += 1;
            let mut head = [0; FRAME];
            put_u32(&mut head, 0, page);
            put_u32(&mut head, 4, if i + 1 == total { page_count } else { 0 });
            put_u32(&mut head, 8, self.salt[0]);
            put_u32(&mut head, 12, self.salt[1]);
            running = sum(self.big_endian, sum(self.big_endian, running, &head[..8]), data);
            put_u32(&mut head, 16, running[0]);
            put_u32(&mut head, 20, running[1]);
            out.extend_from_slice(&head);
            out.extend_from_slice(data);
            numbers.push((page, number));
            if out.len() > 1 << 20 {
                self.file.write(at, &out)?;
                at += out.len() as u64;
                out.clear();
            }
        }
        self.file.write(at, &out)?;
        if sync > 1 {
            self.file.sync()?;
        }
        numbers.into_iter().for_each(|(page, n)| self.index.entry(page).or_default().push(n));
        (self.last, self.sum, self.page_count) = (number, running, page_count);
        Ok(())
    }

    /// Copies pages to the database file, as far as readers allow it. Gives true when all are there.
    pub fn checkpoint(&mut self, database: &dyn File, sync: bool) -> Result<bool> {
        let most = self.readers.values().copied().min().unwrap_or(self.last).min(self.last);
        if most > self.copied {
            if sync {
                self.file.sync()?;
            }
            let mut pages: Vec<(u32, u32)> = self
                .index
                .iter()
                .filter(|(page, _)| **page <= self.page_count)
                .filter_map(|(page, _)| Some((*page, self.find(*page, most)?)))
                .filter(|(_, frame)| *frame > self.copied)
                .collect();
            pages.sort_unstable();
            let mut buffer = vec![0; self.page_size];
            for (page, frame) in pages {
                self.file.read(self.place(frame) + FRAME as u64, &mut buffer)?;
                database.write(u64::from(page - 1) * self.page_size as u64, &buffer)?;
            }
            if most == self.last {
                database.set_len(u64::from(self.page_count) * self.page_size as u64)?;
            }
            if sync {
                database.sync()?;
            }
            self.copied = most;
        }
        Ok(self.copied == self.last)
    }

    /// Makes the file of the log empty after a complete checkpoint.
    pub fn truncate(&mut self) -> Result<()> {
        if self.copied == self.last && self.readers.values().all(|last| *last == 0) {
            self.restart()?;
            self.file.set_len(0)?;
        }
        Ok(())
    }
}
