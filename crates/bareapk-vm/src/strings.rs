//! `java.lang.String`: text of 8-bit units if all of it is ASCII without U+0000, else of 16-bit units.

use std::sync::atomic::Ordering::*;
use std::sync::{Mutex, OnceLock};

use bareapk_dex::mutf8;
use hashbrown::HashTable;

use crate::image::table::{self, Row};
use crate::mem::heap::BlockState;
use crate::object::{CLASS_WORD, Ref, STRING_COUNT, STRING_DATA, STRING_HASH};
use crate::{Env, Thrown};

/// The units of a string in the heap.
#[derive(Clone, Copy)]
pub enum Text<'a> {
    /// ASCII without U+0000.
    Narrow(&'a [u8]),
    Wide(&'a [u16]),
}

impl Text<'_> {
    pub fn len(&self) -> usize {
        match self {
            Text::Narrow(t) => t.len(),
            Text::Wide(t) => t.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn unit(&self, i: usize) -> u16 {
        match self {
            Text::Narrow(t) => t[i].into(),
            Text::Wide(t) => t[i],
        }
    }

    pub fn units(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.len()).map(|i| self.unit(i))
    }

    /// The hash that `String.hashCode` has.
    pub fn java_hash(&self) -> i32 {
        match self {
            Text::Narrow(t) => t.iter().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add((*c).into())),
            Text::Wide(t) => t.iter().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add((*c).into())),
        }
    }

    pub fn same(&self, other: &Text<'_>) -> bool {
        match (self, other) {
            (Text::Narrow(a), Text::Narrow(b)) => a == b,
            (Text::Wide(a), Text::Wide(b)) => a == b,
            // Text that fits into 8 bits is always stored so.
            _ => false,
        }
    }
}

impl std::fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Text::Narrow(t) => t.iter().try_for_each(|c| std::fmt::Write::write_char(f, *c as char)),
            Text::Wide(t) => char::decode_utf16(t.iter().copied())
                .try_for_each(|c| std::fmt::Write::write_char(f, c.unwrap_or('\u{fffd}'))),
        }
    }
}

fn is_narrow(unit: u16) -> bool {
    unit.wrapping_sub(1) < 0x7f
}

/// Looks at all units, also after one that is wide, because the processor then compares many at once.
fn all_narrow(units: &[u16]) -> bool {
    units.chunks(64).all(|part| part.iter().fold(true, |all, u| all & is_narrow(*u)))
}

/// Copies units of which all are narrow.
fn copy_narrow(units: &[u16], to: &mut [u8]) {
    to.iter_mut().zip(units).for_each(|(to, u)| *to = *u as u8);
}

/// Strings of which only one with the same text exists.
#[derive(Default)]
pub(crate) struct Interned {
    own: Mutex<HashTable<Entry>>,
    /// The strings of the start image by their hash. They stay.
    pub ahead: OnceLock<&'static [Row]>,
    /// The same for the image of an app.
    pub app: OnceLock<&'static [Row]>,
}

/// Apps have many thousands of them, so an entry is small.
#[derive(Clone, Copy)]
struct Entry {
    hash: u32,
    /// The offset of the string. The lowest bit is set for a literal, which stays, because the tables of DEX files name it.
    word: u32,
}

impl Entry {
    fn string(self) -> Ref {
        Ref::from_offset(self.word & !1)
    }

    fn is_literal(self) -> bool {
        self.word & 1 != 0
    }

    /// The table wants bits that differ at both ends.
    fn spread(hash: u32) -> u64 {
        u64::from(hash).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
}

impl Interned {
    /// Drops strings that nobody uses.
    pub fn sweep(&self, is_alive: impl Fn(Ref) -> bool) {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        own.retain(|e| e.is_literal() || is_alive(e.string()));
    }

    /// Hash and place of all strings.
    pub fn rows(&self) -> Vec<(u32, u32)> {
        let own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows: Vec<_> = own.iter().map(|e| (e.hash, e.string().offset())).collect();
        rows.sort_unstable_by_key(|r| r.1);
        rows
    }
}

impl Env {
    /// Makes a string of `len` zero units. The caller fills it in before anybody else sees it.
    fn blank_string(&self, len: usize, wide: bool, keep: bool) -> Result<Ref, Thrown> {
        let bytes = if wide { len.saturating_mul(2) } else { len };
        let size = bytes.saturating_add(STRING_DATA as usize + 7) & !7;
        let place = u32::try_from(size).ok().filter(|_| len < 1 << 30).and_then(|size| {
            if keep && let Some(p) = self.vm().heap().alloc_immortal(size) {
                return Some(p);
            }
            self.alloc_words(size)
        });
        let Some(place) = place else { return Err(self.throw_no_memory(size)) };
        let s = Ref::from_offset(place);
        self.store_at(s, CLASS_WORD, self.vm().known().string.id as i32, Relaxed);
        self.store_at(s, STRING_COUNT, (len as i32) << 1 | i32::from(wide), Relaxed);
        Ok(s)
    }

    /// Makes a `java.lang.String`.
    pub fn new_string(&self, text: &str) -> Result<Ref, Thrown> {
        if text.bytes().all(|b| is_narrow(b.into())) {
            return self.string_from_ascii(text.as_bytes(), false);
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        self.string_from_wide(&units, false)
    }

    /// Makes a `java.lang.String` from UTF-16 units, lone surrogates included.
    pub fn new_string_utf16(&self, units: &[u16]) -> Result<Ref, Thrown> {
        let is_wide = !all_narrow(units);
        self.string_with(units.len(), is_wide, |narrow, wide| {
            if is_wide { wide.copy_from_slice(units) } else { copy_narrow(units, narrow) }
        })
    }

    /// Makes a `java.lang.String` from characters with one byte each. Strings keep only ASCII in that form.
    pub(crate) fn new_string_latin1(&self, bytes: &[u8]) -> Result<Ref, Thrown> {
        let is_wide = !bytes.iter().fold(true, |all, b| all & is_narrow((*b).into()));
        self.string_with(bytes.len(), is_wide, |narrow, wide| {
            if is_wide {
                wide.iter_mut().zip(bytes).for_each(|(to, b)| *to = (*b).into());
            } else {
                narrow.copy_from_slice(bytes);
            }
        })
    }

    /// Makes a `java.lang.String` from modified UTF-8, as DEX files and JNI have it.
    pub fn new_string_mutf8(&self, bytes: &[u8]) -> Result<Ref, Thrown> {
        self.string_mutf8(bytes, false)
    }

    fn string_mutf8(&self, bytes: &[u8], keep: bool) -> Result<Ref, Thrown> {
        if bytes.iter().all(|b| is_narrow((*b).into())) {
            return self.string_from_ascii(bytes, keep);
        }
        let units: Vec<u16> = mutf8::Units::new(bytes).collect();
        if units.iter().all(|u| is_narrow(*u)) {
            let narrow: Vec<u8> = units.iter().map(|u| *u as u8).collect();
            return self.string_from_ascii(&narrow, keep);
        }
        self.string_from_wide(&units, keep)
    }

    /// `bytes` must be ASCII without zeros.
    pub(crate) fn string_from_ascii(&self, bytes: &[u8], keep: bool) -> Result<Ref, Thrown> {
        debug_assert!(bytes.iter().all(|b| is_narrow((*b).into())));
        let s = self.blank_string(bytes.len(), false, keep)?;
        // SAFETY: the new string has room for `len` bytes, and nobody else sees it.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.at(s.offset() + STRING_DATA), bytes.len())
        };
        Ok(s)
    }

    /// `units` must have one that does not fit into the narrow form.
    fn string_from_wide(&self, units: &[u16], keep: bool) -> Result<Ref, Thrown> {
        let s = self.blank_string(units.len(), true, keep)?;
        // SAFETY: the new string has room for `len` units, and nobody else sees it.
        unsafe {
            std::ptr::copy_nonoverlapping(
                units.as_ptr(),
                self.at(s.offset() + STRING_DATA).cast(),
                units.len(),
            )
        };
        Ok(s)
    }

    /// Makes a string by a function that writes its units, for joins and copies without a buffer in between.
    pub(crate) fn string_with(
        &self,
        len: usize,
        wide: bool,
        fill: impl FnOnce(&mut [u8], &mut [u16]),
    ) -> Result<Ref, Thrown> {
        let s = self.blank_string(len, wide, false)?;
        let p = self.at(s.offset() + STRING_DATA);
        // SAFETY: the new string has room for `len` units of the chosen size, and nobody else sees it.
        unsafe {
            if wide {
                fill(&mut [], std::slice::from_raw_parts_mut(p.cast(), len));
            } else {
                fill(std::slice::from_raw_parts_mut(p, len), &mut []);
            }
        }
        Ok(s)
    }

    /// The units of a string, without a copy. The text never changes, and it lives as long as the string.
    ///
    /// # Panics
    /// If `s` is not a string.
    pub fn text(&self, s: Ref) -> Text<'_> {
        assert!(!s.is_null() && self.class_of(s).is_string(), "{s:?} is not a string");
        let count = self.load_at::<i32>(s, STRING_COUNT, Relaxed) as u32;
        let len = (count >> 1) as usize;
        let p = self.at(s.offset() + STRING_DATA);
        // The text can go to the system.
        self.vm().bring_back(p, len << (count & 1));
        // SAFETY: a string has `count >> 1` units behind its header, and they do not change.
        unsafe {
            if count & 1 == 0 {
                Text::Narrow(std::slice::from_raw_parts(p, len))
            } else {
                Text::Wide(std::slice::from_raw_parts(p.cast(), len))
            }
        }
    }

    /// Copies a `java.lang.String`. Lone surrogates become U+FFFD. Throws `NullPointerException` for null.
    pub fn string(&self, s: Ref) -> Result<String, Thrown> {
        if s.is_null() {
            return Err(self.throw("java/lang/NullPointerException", "string is null"));
        }
        Ok(match self.text(s) {
            Text::Narrow(t) => t.iter().map(|c| *c as char).collect(),
            wide => wide.to_string(),
        })
    }

    /// `String.hashCode`, which remembers its answer.
    pub(crate) fn string_hash(&self, s: Ref) -> i32 {
        let known = self.load_at::<i32>(s, STRING_HASH, Relaxed);
        if known != 0 {
            return known;
        }
        let h = self.text(s).java_hash();
        self.store_at(s, STRING_HASH, h, Relaxed);
        h
    }

    /// The one string with this text.
    pub fn intern(&self, s: Ref) -> Ref {
        self.intern_as(s, false)
    }

    fn intern_as(&self, s: Ref, literal: bool) -> Ref {
        let hash = self.string_hash(s) as u32;
        let text = self.text(s);
        let interned = &self.vm().interned;
        for rows in [&interned.ahead, &interned.app].into_iter().filter_map(OnceLock::get) {
            if let Some(known) = table::find(rows, hash, |o| self.text(Ref::from_offset(o)).same(&text)) {
                return Ref::from_offset(known);
            }
        }
        // The thread stays managed while it holds the lock, so no collection starts before it is free again.
        let mut own = self.vm().interned.own.lock().unwrap_or_else(|e| e.into_inner());
        let is_same = |e: &Entry| e.hash == hash && self.text(e.string()).same(&text);
        if let Some(e) = own.find_mut(Entry::spread(hash), is_same) {
            e.word |= u32::from(literal);
            return e.string();
        }
        let entry = Entry { hash, word: s.offset() | u32::from(literal) };
        own.insert_unique(Entry::spread(hash), entry, |e| Entry::spread(e.hash));
        s
    }

    /// The texts of the strings that this session has interned itself, as modified UTF-8.
    pub(crate) fn own_interned(&self) -> Vec<Vec<u8>> {
        let own = self.vm().interned.own.lock().unwrap_or_else(|e| e.into_inner());
        let texts = own.iter().map(|e| self.text(e.string()));
        texts.map(|text| mutf8::encode(text.units())).collect()
    }

    /// Adds the strings of an app image. False if this session has one of them already at another place.
    pub(crate) fn take_app_strings(&self, rows: &'static [Row]) -> bool {
        let interned = &self.vm().interned;
        let own = interned.own.lock().unwrap_or_else(|e| e.into_inner());
        let is_there = |[hash, place]: &Row| {
            let text = self.text(Ref::from_offset(*place));
            let is_same = |e: &Entry| e.hash == *hash && self.text(e.string()).same(&text);
            own.find(Entry::spread(*hash), is_same).is_some()
        };
        // The session has fewer strings than the image, but a look into a small table costs little.
        let is_free = !rows.iter().any(|r| r[1] != 0 && is_there(r));
        if is_free {
            let _ = interned.app.set(rows);
        }
        is_free
    }

    /// The string of a literal in code.
    pub(crate) fn intern_literal(&self, bytes: &[u8]) -> Result<Ref, Thrown> {
        let s = self.string_mutf8(bytes, true)?;
        let only = self.intern_as(s, true);
        if self.vm().heap().state(only.offset()) != BlockState::Immortal {
            // A literal that is too long for the immortal blocks, or one that `String.intern` has met before.
            std::mem::forget(self.global(only));
        }
        Ok(only)
    }
}
