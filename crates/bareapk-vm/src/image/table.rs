//! Hash tables of rows in the memory range: a hash and a value that is not zero. A row with zeros is free. They only grow
//! while they are made, so a session reads those of a start image as they are.

use std::io;

use crate::mem::space::Space;

pub(crate) type Row = [u32; 2];

/// Makes a table in new memory of the range. Of rows with the same hash, earlier ones are found first.
pub(crate) fn make(
    space: &Space,
    rows: impl ExactSizeIterator<Item = (u32, u32)>,
) -> io::Result<&'static [Row]> {
    let len = length_for(rows.len());
    let memory = space.add_zeros(len * size_of::<Row>())?;
    // SAFETY: the memory is new, large enough and aligned to a page, and zeros are free rows.
    let table: &'static mut [Row] = unsafe { std::slice::from_raw_parts_mut(memory.cast(), len) };
    fill(table, rows);
    Ok(table)
}

/// The same outside of the range.
pub(crate) fn rows(rows: impl ExactSizeIterator<Item = (u32, u32)>) -> Vec<Row> {
    let mut table = vec![[0, 0]; length_for(rows.len())];
    fill(&mut table, rows);
    table
}

fn length_for(rows: usize) -> usize {
    (rows * 3 / 2 + 1).next_power_of_two()
}

fn fill(table: &mut [Row], rows: impl Iterator<Item = (u32, u32)>) {
    let mask = table.len() - 1;
    for (hash, value) in rows {
        debug_assert!(value != 0);
        let mut at = hash as usize & mask;
        while table[at][1] != 0 {
            at = (at + 1) & mask;
        }
        table[at] = [hash, value];
    }
}

/// The value of the first row with this hash for which `same` is true.
#[inline]
pub(crate) fn find(table: &[Row], hash: u32, mut same: impl FnMut(u32) -> bool) -> Option<u32> {
    let mask = table.len().checked_sub(1)?;
    let mut at = hash as usize & mask;
    // A table always has free rows, but one in a damaged file could be full.
    for _ in 0..table.len() {
        let [h, value] = table[at];
        if value == 0 {
            return None;
        }
        if h == hash && same(value) {
            return Some(value);
        }
        at = (at + 1) & mask;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_was_put_in() {
        let space = Space::new(false).unwrap();
        let rows: Vec<(u32, u32)> = (1..=1000).map(|i| (i % 7 * 0x100_0000 + i % 300, i)).collect();
        let table = make(&space, rows.iter().copied()).unwrap();
        for (hash, value) in &rows {
            assert_eq!(find(table, *hash, |v| v == *value), Some(*value));
        }
        assert_eq!(find(table, 5, |v| v == 1001), None);
        assert_eq!(find(table, 0xdead_beef, |_| true), None);
        assert_eq!(find(&[], 1, |_| true), None);
        assert_eq!(find(&[[1, 1], [1, 2]], 1, |_| false), None, "a full table ends");
        let empty = make(&space, std::iter::empty::<(u32, u32)>()).unwrap();
        assert_eq!(find(empty, 0, |_| true), None);
    }
}
