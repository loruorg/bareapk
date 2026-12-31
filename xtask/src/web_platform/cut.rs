//! Takes the code of methods that nobody has used out of a DEX file. All offsets stay the same: zeros take the place of the
//! code, and they cost almost nothing when the file is compressed. The server has what was cut in parts, and the engine gets
//! a part when a method without instructions is called.
//!
//! The part `N` of `X.dex` is the file `X.dex.parts/N`. It has the code whose offset is in the block `N` of the file, in the
//! order of the offsets: for each method the offset, the length and the bytes, with zeros up to a multiple of four. The
//! numbers have 32 bits and are little endian.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bareapk_dex::{Dex, Reader};

use super::code::Aligned;
use super::{Result, folder};

/// Bytes of a block. The engine counts with the same number.
const BLOCK: usize = 256 << 10;

struct Cut {
    dex: Vec<u8>,
    /// What was cut, by the number of the block.
    parts: BTreeMap<usize, Vec<u8>>,
    /// Bytes of code that stay, and those of all.
    kept: usize,
    all: usize,
}

/// The end of the code at an offset, with its exception handlers.
fn end_of(data: &[u8], at: usize) -> Result<usize> {
    let mut r = Reader::new(data, at, "code");
    r.bytes(6)?;
    let tries = usize::from(r.u16()?);
    r.bytes(4)?;
    let units = r.u32()? as usize;
    r.bytes(units * 2)?;
    if tries > 0 {
        r.bytes(units % 2 * 2 + tries * 8)?;
        for _ in 0..r.uleb()? {
            let size = r.sleb()?;
            // Each has a type and an address. The one for all types has only an address.
            for _ in 0..size.unsigned_abs() * 2 + u32::from(size <= 0) {
                r.uleb()?;
            }
        }
    }
    Ok(r.pos())
}

/// `used` has the offsets of the code that stays.
fn cut(data: &[u8], used: &BTreeSet<u32>) -> Result<Cut> {
    let aligned = Aligned::new(data);
    let dex = Dex::parse(aligned.bytes())?;
    let mut places = BTreeSet::new();
    for class in dex.class_defs() {
        for method in dex.class_data(&class)?.methods()? {
            places.extend(Some(method?.code_off).filter(|at| *at != 0));
        }
    }
    if let Some(unknown) = used.iter().find(|at| !places.contains(at)) {
        return Err(format!("no method has code at {unknown}. The list is for another file").into());
    }
    let mut out = Cut { dex: data.to_vec(), parts: BTreeMap::new(), kept: 0, all: 0 };
    for at in places {
        let start = at as usize;
        let end = end_of(data, start)?;
        out.all += end - start;
        if used.contains(&at) {
            out.kept += end - start;
            continue;
        }
        let part = out.parts.entry(start / BLOCK).or_default();
        part.extend(at.to_le_bytes());
        part.extend(((end - start) as u32).to_le_bytes());
        part.extend(&data[start..end]);
        part.resize(part.len().next_multiple_of(4), 0);
        out.dex[start..end].fill(0);
    }
    Ok(out)
}

/// Cuts the DEX files of a platform folder. Each line of a list has the name of a file and the offset of code that stays.
pub fn run(platform: &Path, lists: &[String]) -> Result<()> {
    let mut used: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for list in lists {
        let text = std::fs::read_to_string(list).map_err(|e| format!("cannot read {list}: {e}"))?;
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            let parts = line.split_once(' ').and_then(|(file, at)| Some((file, at.trim().parse().ok()?)));
            let (file, at) = parts.ok_or_else(|| format!("{list}: `{line}` is no name with an offset"))?;
            let name = file.rsplit('/').next().unwrap_or(file);
            used.entry(name.to_owned()).or_default().insert(at);
        }
    }
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(platform.join("framework"))? {
        names.extend(entry?.file_name().into_string().ok().filter(|name| name.ends_with(".dex")));
    }
    names.sort();
    if let Some(other) = used.keys().find(|name| !names.contains(name)) {
        return Err(format!("{} has no file {other}", platform.display()).into());
    }
    for name in names {
        let used = used.remove(&name).unwrap_or_default();
        let path = platform.join("framework").join(&name);
        let data = std::fs::read(&path)?;
        let parts = platform.join("framework").join(format!("{name}.parts"));
        if parts.exists() {
            return Err(format!("{name} is cut already").into());
        }
        let cut = cut(&data, &used).map_err(|e| format!("{name}: {e}"))?;
        for (block, bytes) in &cut.parts {
            folder::write(&parts.join(block.to_string()), bytes)?;
        }
        folder::write(&path, &cut.dex)?;
        println!(
            "{name}: {} of {} bytes of code stay, {} parts for the server",
            cut.kept,
            cut.all,
            cut.parts.len()
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)] // Tests of the reader use the rest of it.
#[path = "../../../crates/bareapk-dex/tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::support::{Class, Method, write};
    use super::*;

    #[test]
    fn used_code_stays_and_the_parts_have_the_rest() {
        let method = |name, code: Vec<u16>, tries| Method {
            name,
            ret: "V",
            params: &[],
            access: 9,
            registers: 1,
            ins: 0,
            code,
            tries,
            debug: Vec::new(),
        };
        // The second one goes over the border of a block, and the last one has a handler.
        let methods = vec![
            method("first", vec![0x000e], Vec::new()),
            method("large", [vec![0; BLOCK], vec![0x000e]].concat(), Vec::new()),
            method("last", vec![0x0000, 0x000e], vec![(0, 1, vec![(None, 1)])]),
        ];
        let class = Class {
            name: "LA;",
            parent: "Ljava/lang/Object;",
            interfaces: &[],
            static_fields: Vec::new(),
            fields: Vec::new(),
            methods,
            static_values: Vec::new(),
            annotation: None,
        };
        let (data, _) = write(&[class], &[]);
        let sizes = |data: &[u8]| -> Vec<(u32, usize)> {
            let aligned = Aligned::new(data);
            let dex = Dex::parse(aligned.bytes()).unwrap();
            let class = dex.class_defs().next().unwrap();
            let methods = dex.class_data(&class).unwrap().methods().unwrap();
            let size = |at: u32| (at, dex.code(at).unwrap().insns.len());
            methods.map(|m| size(m.unwrap().code_off)).collect()
        };
        let before = sizes(&data);
        assert_eq!(before.iter().map(|(_, size)| *size).collect::<BTreeSet<_>>(), [1, 2, BLOCK + 1].into());
        let place = |size: usize| before.iter().find(|(_, own)| *own == size).unwrap().0;
        let small = cut(&data, &[place(1)].into()).unwrap();
        assert_eq!(small.dex.len(), data.len());
        for (at, size) in sizes(&small.dex) {
            assert_eq!(size, if at == place(1) { 1 } else { 0 }, "code at {at}");
        }
        let mut again = small.dex;
        let mut count = 0;
        for (block, part) in small.parts {
            let mut rest = &part[..];
            while let [a, b, c, d, e, f, g, h, bytes @ ..] = rest {
                let (at, len) = (u32::from_le_bytes([*a, *b, *c, *d]), u32::from_le_bytes([*e, *f, *g, *h]));
                let (at, len) = (at as usize, len as usize);
                assert_eq!(at / BLOCK, block);
                again[at..at + len].copy_from_slice(&bytes[..len]);
                rest = &bytes[len.next_multiple_of(4)..];
                count += 1;
            }
            assert!(rest.is_empty());
        }
        assert_eq!(count, 2);
        assert!(again == data, "the parts do not bring the file back");
        assert!(cut(&data, &[place(1) + 4].into()).is_err(), "a list for another file");
    }
}
