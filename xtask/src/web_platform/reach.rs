//! Finds the resources with files that somebody can ask for: the public ones, those that the code of the platform names, and all
//! that these refer to.

use std::collections::{BTreeSet, HashMap};

use super::Result;
use super::table::Table;

/// The flag of a value that apps can name.
const PUBLIC: u8 = 2;

/// The numbers at every second or fourth byte. Code has them at every second one.
fn numbers(data: &[u8], step: usize) -> impl Iterator<Item = u32> + '_ {
    let last = data.len().saturating_sub(3);
    (0..last).step_by(step).map(|at| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]))
}

/// `read` gives the content of a file, and `code` has the DEX files. A number that looks like that of a resource counts as one,
/// so the result can have a few too many.
pub fn wanted(
    table: &Table,
    read: impl Fn(&str) -> Result<Vec<u8>>,
    code: &[Vec<u8>],
) -> Result<BTreeSet<u32>> {
    let mut values: HashMap<u32, Vec<&[u8]>> = HashMap::new();
    for (id, value) in table.values() {
        values.entry(id).or_default().push(value);
    }
    let public = values.iter().filter(|(_, all)| all.iter().any(|value| value[2] & PUBLIC != 0));
    let mut open: Vec<u32> = public.map(|(id, _)| *id).collect();
    open.extend(code.iter().flat_map(|dex| numbers(dex, 2)).filter(|id| values.contains_key(id)));
    let mut out = BTreeSet::new();
    while let Some(id) = open.pop() {
        if !out.insert(id) {
            continue;
        }
        for value in &values[&id] {
            open.extend(numbers(value, 4).filter(|other| values.contains_key(other)));
            if let Some(file) = table.file(value).filter(|file| file.ends_with(".xml")) {
                open.extend(numbers(&read(&file)?, 4).filter(|other| values.contains_key(other)));
            }
        }
    }
    Ok(out)
}
