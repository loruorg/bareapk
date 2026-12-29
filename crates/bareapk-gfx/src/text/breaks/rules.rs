//! A state machine that finds the places between which a line may end. The tables come from ICU.

use crate::text::unicode::char_at;

/// Compiled rules (`line.brk` and others).
#[derive(Clone, Debug)]
pub(super) struct Rules {
    row: usize,
    states: Vec<u16>,
    trie: Trie,
    /// Categories from here on are characters of scripts that need a dictionary.
    dictionary: u16,
    /// The rules want to know about the start of the text.
    start_matters: bool,
}

/// Values for characters, as ICU stores them.
#[derive(Clone, Debug)]
struct Trie {
    index: Vec<u16>,
    data: Vec<u16>,
    high_start: u32,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.0.get(at..at.checked_add(4)?)?.try_into().ok()?))
    }

    fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.0.get(at..at.checked_add(2)?)?.try_into().ok()?))
    }
}

/// Columns of a row before the next states: accepting, look ahead and the index of the tag.
const HEAD: usize = 3;

impl Rules {
    pub fn new(bytes: &[u8]) -> Option<Rules> {
        let r = Reader(bytes);
        if r.u32(0)? != 0xb1a0 || bytes.get(4) != Some(&6) {
            return None;
        }
        let categories = r.u32(12)? as usize;
        let table = r.u32(16)? as usize;
        let count = r.u32(table)? as usize;
        let row_len = r.u32(table + 4)? as usize;
        let dictionary = r.u32(table + 8)?;
        let flags = r.u32(table + 16)?;
        let narrow = flags & 4 != 0;
        let row = HEAD + categories;
        let size = if narrow { row } else { row * 2 };
        if row_len < size || categories > 1 << 12 || count > 1 << 16 {
            return None;
        }
        let mut states = Vec::with_capacity(count * row);
        for s in 0..count {
            for c in 0..row {
                let at = table + 20 + s * row_len;
                states.push(if narrow { *bytes.get(at + c)? as u16 } else { r.u16(at + c * 2)? });
            }
            // Every next state exists, so the machine needs no checks while it runs.
            if states[s * row + HEAD..].iter().any(|n| *n as usize >= count) {
                return None;
            }
        }
        if count < 2 || categories < 3 {
            return None;
        }
        let trie = Trie::new(&Reader(bytes.get(r.u32(32)? as usize..)?), categories)?;
        Some(Rules { row, states, trie, dictionary: dictionary as u16, start_matters: flags & 2 != 0 })
    }

    pub fn needs_dictionary(&self, c: u32) -> bool {
        self.trie.get(c) >= self.dictionary
    }

    /// The next boundary after `from`, which is a boundary, and whether dictionary words lie between.
    fn next(&self, text: &[u16], from: usize) -> (usize, bool) {
        const RUN: u8 = 0;
        const START: u8 = 1;
        const END: u8 = 2;
        let mut ahead: Vec<(u16, usize)> = Vec::new();
        let mut words = 0;
        let mut result = from;
        let mut at = from;
        let read = |at: &mut usize| {
            if *at >= text.len() {
                return None;
            }
            let (c, n) = char_at(text, *at);
            *at += n;
            Some(c)
        };
        let mut c = read(&mut at);
        let mut state = 1usize;
        let mut mode = if self.start_matters { START } else { RUN };
        let mut category = if mode == START { 2 } else { 0 };
        loop {
            match c {
                None if mode == END => break,
                None => {
                    mode = END;
                    category = 1;
                }
                Some(c) if mode == RUN => {
                    category = self.trie.get(c) as usize;
                    words += usize::from(category as u16 >= self.dictionary);
                }
                Some(_) => {}
            }
            state = self.states[state * self.row + HEAD + category] as usize;
            let row = &self.states[state * self.row..][..HEAD];
            let (accepting, look) = (row[0], row[1]);
            if accepting == 1 {
                if mode != START {
                    result = at;
                }
            } else if accepting > 1
                && let Some((_, p)) = ahead.iter().find(|a| a.0 == accepting)
            {
                return (*p, words > 0);
            }
            if look > 1 {
                match ahead.iter_mut().find(|a| a.0 == look) {
                    Some(a) => a.1 = at,
                    None => ahead.push((look, at)),
                }
            }
            if state == 0 {
                break;
            }
            match mode {
                RUN => c = read(&mut at),
                START => mode = RUN,
                _ => {}
            }
        }
        if result == from {
            result = from + char_at(text, from).1;
        }
        (result, words > 0)
    }

    /// Every boundary after the start of the text, up to its end.
    pub fn boundaries(
        &self,
        text: &[u16],
        dictionary: impl Fn(&Rules, usize, usize, &mut Vec<usize>),
    ) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let (next, words) = self.next(text, at);
            if words && next - at > 1 {
                dictionary(self, at, next, &mut out);
            }
            out.push(next);
            at = next;
        }
        out
    }
}

impl Trie {
    fn new(r: &Reader<'_>, categories: usize) -> Option<Trie> {
        if r.u32(0)? != 0x5472_6933 {
            return None;
        }
        let options = r.u16(4)?;
        let fast = options >> 6 & 3 == 0;
        let index_len = r.u16(6)? as usize;
        let data_len = r.u16(8)? as usize | (options as usize & 0xf000) << 4;
        let high_start = (r.u16(14)? as u32) << 9;
        let index = (0..index_len).map(|i| r.u16(16 + i * 2)).collect::<Option<Vec<_>>>()?;
        let from = 16 + index_len * 2;
        let data = match options & 7 {
            0 => (0..data_len).map(|i| r.u16(from + i * 2)).collect::<Option<Vec<_>>>()?,
            2 => (0..data_len).map(|i| r.0.get(from + i).map(|v| *v as u16)).collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        let fits = data.iter().all(|v| (*v as usize) < categories);
        (fast && fits && index_len >= 0x400 && data_len >= 2).then_some(Trie { index, data, high_start })
    }

    #[inline]
    fn get(&self, c: u32) -> u16 {
        let i = if c <= 0xffff {
            self.index[(c >> 6) as usize] as usize + (c & 0x3f) as usize
        } else if c >= self.high_start {
            self.data.len() - 2
        } else {
            self.supplementary(c).unwrap_or(self.data.len() - 1)
        };
        self.data.get(i).copied().unwrap_or(0)
    }

    fn supplementary(&self, c: u32) -> Option<usize> {
        let get = |i: usize| self.index.get(i).map(|v| *v as usize);
        let c = c as usize;
        let i1 = (c >> 14) + 0x400 - 4;
        let block = get(get(i1)? + (c >> 9 & 0x1f))?;
        let i3 = c >> 4 & 0x1f;
        let data = if block & 0x8000 == 0 {
            get(block + i3)?
        } else {
            // Groups of nine: the upper bits of eight indexes, then the indexes.
            let group = (block & 0x7fff) + (i3 & !7) + (i3 >> 3);
            let k = i3 & 7;
            get(group)? << (2 + 2 * k) & 0x30000 | get(group + 1 + k)?
        };
        Some(data + (c & 0xf))
    }
}
