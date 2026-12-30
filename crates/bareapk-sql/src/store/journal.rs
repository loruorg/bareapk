//! The rollback journal: the old pages of a change, so that a crash in the middle can be undone.

use std::sync::Arc;

use super::{put_u32, u32_at};
use crate::error::Result;
use crate::vfs::{File, OpenMode, Vfs, random};

const MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
const SECTOR: usize = 512;
const HEADER: usize = 28;

/// `PRAGMA journal_mode`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum JournalMode {
    #[default]
    Delete,
    Truncate,
    Persist,
    Memory,
    Off,
    Wal,
}

impl JournalMode {
    pub const ALL: [(JournalMode, &'static str); 6] = [
        (JournalMode::Delete, "delete"),
        (JournalMode::Truncate, "truncate"),
        (JournalMode::Persist, "persist"),
        (JournalMode::Memory, "memory"),
        (JournalMode::Off, "off"),
        (JournalMode::Wal, "wal"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(m, _)| *m == self).map_or("delete", |(_, n)| n)
    }

    pub fn of_name(name: &str) -> Option<JournalMode> {
        Self::ALL.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)).map(|(m, _)| *m)
    }

    fn has_file(self) -> bool {
        matches!(self, JournalMode::Delete | JournalMode::Truncate | JournalMode::Persist)
    }
}

fn checksum(nonce: u32, page: &[u8]) -> u32 {
    let mut sum = nonce;
    let mut at = page.len() as i64 - 200;
    while at > 0 {
        sum = sum.wrapping_add(page[at as usize].into());
        at -= 200;
    }
    sum
}

/// Writes the old pages. Afterwards the database file can be changed.
pub(crate) fn write<'a>(
    vfs: &dyn Vfs,
    path: &str,
    mode: JournalMode,
    sync: u8,
    page_size: usize,
    old_count: u32,
    pages: impl Iterator<Item = (u32, &'a [u8])>,
) -> Result<Option<Arc<dyn File>>> {
    if !mode.has_file() {
        return Ok(None);
    }
    let file = vfs.open(path, OpenMode::Create)?;
    let nonce = random() as u32;
    let mut out = vec![0; SECTOR];
    out[..8].copy_from_slice(&MAGIC);
    put_u32(&mut out, 12, nonce);
    put_u32(&mut out, 16, old_count);
    put_u32(&mut out, 20, SECTOR as u32);
    put_u32(&mut out, 24, page_size as u32);
    let (mut count, mut at) = (0u32, 0u64);
    for (number, page) in pages {
        out.extend(number.to_be_bytes());
        out.extend_from_slice(page);
        out.extend(checksum(nonce, page).to_be_bytes());
        count += 1;
        if out.len() > 1 << 20 {
            file.write(at, &out)?;
            at += out.len() as u64;
            out.clear();
        }
    }
    file.write(at, &out)?;
    // The count comes after the pages are on the disk. Until then the journal says that there is nothing to undo.
    if sync > 1 {
        file.sync()?;
    }
    file.write(8, &count.to_be_bytes())?;
    if sync > 0 {
        file.sync()?;
    }
    Ok(Some(file))
}

/// Ends the journal. This is the moment at which a change counts, so it must reach the disk before the answer.
pub(crate) fn finish(vfs: &dyn Vfs, path: &str, mode: JournalMode, sync: u8, file: &dyn File) -> Result<()> {
    match mode {
        JournalMode::Truncate => file.set_len(0)?,
        JournalMode::Persist => file.write(0, &[0; HEADER])?,
        _ => return Ok(vfs.delete(path)?),
    }
    if sync > 1 {
        file.sync()?;
    }
    Ok(())
}

/// The name of the journal of several files at once, which a journal can have at its end.
fn super_journal(file: &dyn File, len: u64) -> Option<String> {
    let mut tail = [0; 16];
    if len < 16 || file.read(len - 16, &mut tail).ok()? != 16 || tail[8..] != MAGIC {
        return None;
    }
    let (size, sum) = (u32_at(&tail, 0) as usize, u32_at(&tail, 4));
    if size == 0 || size as u64 > len - 16 || size > 4096 {
        return None;
    }
    let mut name = vec![0; size];
    file.read(len - 16 - size as u64, &mut name).ok()?;
    let own = name.iter().fold(0u32, |s, b| s.wrapping_add((*b).into()));
    (own == sum).then(|| String::from_utf8_lossy(&name).into_owned())
}

/// Undoes what a crash has left. Gives true if the database file has changed.
pub(crate) fn recover(vfs: &dyn Vfs, path: &str, database: &dyn File) -> Result<bool> {
    if !vfs.exists(path) {
        return Ok(false);
    }
    let file = vfs.open(path, OpenMode::Write)?;
    let len = file.len()?;
    let mut header = [0; HEADER];
    if len < HEADER as u64 || file.read(0, &mut header)? != HEADER || header[..8] != MAGIC {
        // It is empty, or the change that it belongs to is complete.
        return Ok(false);
    }
    if super_journal(&*file, len).is_some_and(|name| !vfs.exists(&name)) {
        vfs.delete(path)?;
        return Ok(false);
    }
    let old_count = u32_at(&header, 16);
    let page_size = u32_at(&header, 24) as usize;
    if !page_size.is_power_of_two() || !(512..=65536).contains(&page_size) {
        return Ok(false);
    }
    let mut at = 0u64;
    'parts: while at + (HEADER as u64) <= len {
        if file.read(at, &mut header)? != HEADER || header[..8] != MAGIC {
            break;
        }
        let nonce = u32_at(&header, 12);
        let sector = u64::from(u32_at(&header, 20)).clamp(SECTOR as u64, 1 << 16);
        let record = page_size as u64 + 8;
        let fits = len.saturating_sub(at + sector) / record;
        let count = match u32_at(&header, 8) {
            u32::MAX => fits,
            n => u64::from(n).min(fits),
        };
        at += sector;
        let mut buffer = vec![0; record as usize];
        for _ in 0..count {
            if file.read(at, &mut buffer)? != buffer.len() {
                break 'parts;
            }
            at += record;
            let number = u32_at(&buffer, 0);
            let page = &buffer[4..4 + page_size];
            if number == 0 || checksum(nonce, page) != u32_at(&buffer, 4 + page_size) {
                break 'parts;
            }
            if number <= old_count {
                database.write(u64::from(number - 1) * page_size as u64, page)?;
            }
        }
        at = at.div_ceil(sector) * sector;
    }
    database.set_len(u64::from(old_count) * page_size as u64)?;
    database.sync()?;
    vfs.delete(path)?;
    Ok(true)
}
