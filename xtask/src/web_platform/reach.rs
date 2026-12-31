//! Finds the resources with files that somebody can ask for: the public ones, those that the code of the platform names, and all
//! that these refer to. Some of them are needed soon: those that the code and the themes of new apps lead to.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::Result;
use super::table::Table;

/// The flag of a value that apps can name.
const PUBLIC: u8 = 2;
/// The flag of a value with several parts, such as a style.
const COMPLEX: u8 = 1;
/// The first half of the numbers of all styles of the platform. It is public, so it never changes.
const STYLE: u32 = 0x0103;
/// Parts of the names of styles for apps that were made for Android 5 or later.
const NEW: [&str; 2] = ["Material", "DeviceDefault"];

pub struct Wanted {
    pub all: BTreeSet<u32>,
    /// Without those that only late classes name.
    pub early: BTreeSet<u32>,
    pub soon: BTreeSet<u32>,
}

/// The DEX files of the platform: those that are always there, and those that come late.
pub struct Code {
    pub first: Vec<Vec<u8>>,
    pub late: Vec<Vec<u8>>,
}

/// The numbers in a value or a file, each at a multiple of four bytes.
fn numbers(data: &[u8]) -> impl Iterator<Item = u32> + '_ {
    data.as_chunks::<4>().0.iter().map(|part| u32::from_le_bytes(*part))
}

/// The numbers that code loads with the instruction for constants of 32 bits.
fn constants(dex: &[u8]) -> impl Iterator<Item = u32> + '_ {
    const CONST: u8 = 0x14;
    (0..dex.len().saturating_sub(5)).step_by(2).filter(|at| dex[*at] == CONST).map(|at| word(dex, at + 2))
}

fn word(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

struct Reach<'a, R> {
    table: &'a Table<'a>,
    values: HashMap<u32, Vec<&'a [u8]>>,
    read: R,
}

impl<R: Fn(&str) -> Result<Vec<u8>>> Reach<'_, R> {
    fn known(&self, numbers: impl Iterator<Item = u32>) -> Vec<u32> {
        numbers.filter(|id| self.values.contains_key(id)).collect()
    }

    /// What a style says, with all that it has from its parents. What it says anew hides what they say.
    fn style(&self, id: u32) -> Vec<u32> {
        let (mut out, mut next) = (BTreeMap::new(), Some(id));
        let mut seen = BTreeSet::new();
        while let Some(all) = next.filter(|id| seen.insert(*id)).and_then(|id| self.values.get(&id)) {
            next = None;
            for value in all.iter().filter(|value| value[2] & COMPLEX != 0) {
                let size = usize::from(u16::from_le_bytes([value[0], value[1]]));
                for at in (size..value.len()).step_by(12) {
                    out.entry(word(value, at)).or_insert(word(value, at + 8));
                }
                next = Some(word(value, 8));
            }
        }
        self.known(out.into_values())
    }

    /// All that a value refers to.
    fn next(&self, id: u32, hides: bool) -> Result<Vec<u32>> {
        if hides && id >> 16 == STYLE {
            return Ok(self.style(id));
        }
        let mut out = Vec::new();
        for value in &self.values[&id] {
            out.extend(self.known(numbers(value)));
            if let Some(file) = self.table.file(value).filter(|file| file.ends_with(".xml")) {
                out.extend(self.known(numbers(&(self.read)(&file)?)));
            }
        }
        Ok(out)
    }

    /// Goes from some values to all others. `hides` leaves out what a style hides.
    fn follow(&self, mut open: Vec<u32>, hides: bool) -> Result<BTreeSet<u32>> {
        let mut out = BTreeSet::new();
        while let Some(id) = open.pop() {
            if out.insert(id) {
                open.extend(self.next(id, hides)?);
            }
        }
        Ok(out)
    }
}

/// `read` gives the content of a file, and `is_named` knows the names by which the engine asks for resources. Every number that is that of a resource counts as one, so
/// the result can have a few too many.
pub fn wanted(
    table: &Table,
    read: impl Fn(&str) -> Result<Vec<u8>>,
    code: &Code,
    is_named: impl Fn(&str) -> bool,
) -> Result<Wanted> {
    let mut values: HashMap<u32, Vec<&[u8]>> = HashMap::new();
    for (id, value) in table.values() {
        values.entry(id).or_default().push(value);
    }
    let reach = Reach { table, values, read };
    let mut soon = reach.known(code.first.iter().flat_map(|dex| constants(dex)));
    let named = table.values().filter(|(_, value)| table.file(value).is_some());
    let named = named.filter(|(id, value)| table.name(*id, value).is_some_and(|name| is_named(&name)));
    soon.extend(named.map(|(id, _)| id));
    let mut early = soon.clone();
    let is_public = |all: &[&[u8]]| all.iter().any(|value| value[2] & PUBLIC != 0);
    early.extend(reach.values.iter().filter(|(_, all)| is_public(all)).map(|(id, _)| *id));
    let mut all = early.clone();
    all.extend(reach.known(code.late.iter().flat_map(|dex| constants(dex))));
    let is_new = |id: u32, value: &[u8]| {
        id >> 16 == STYLE
            && table.name(id, value).is_some_and(|name| NEW.iter().any(|part| name.contains(part)))
    };
    soon.extend(table.values().filter(|(id, value)| is_new(*id, value)).map(|(id, _)| id));
    Ok(Wanted {
        all: reach.follow(all, false)?,
        early: reach.follow(early, false)?,
        soon: reach.follow(soon, true)?,
    })
}
