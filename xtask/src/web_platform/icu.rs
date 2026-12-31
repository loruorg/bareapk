//! Makes the data package of ICU small: English, and only small tables for old character sets. The large tables become files
//! beside it.

use super::Result;

const MAGIC: [u8; 2] = [0xda, 0x27];
/// Items begin at such places.
const STEP: usize = 16;
/// Folders with a file for each language, and those that lie in the package itself.
const BY_LANGUAGE: [&str; 8] = ["", "brkitr/", "coll/", "curr/", "lang/", "region/", "unit/", "zone/"];

/// The largest table of a character set that stays. Those of sets with 256 characters, such as `windows-1251`, are smaller. The
/// large ones are for scripts of East Asia, and the engine gets one when an app asks for it.
const LARGEST_TABLE: usize = 6000;
/// The rules for names of the internet with other letters than English ones.
const NAMES: &str = "rfc3491.spp";

/// Rules for writing in other letters, and the names of all characters.
const OF_FEW: [&str; 2] = ["translit/root.res", "unames.icu"];

/// Whether an app in English can need an item. `name` is without the name of the package, and `size` is in bytes.
fn is_wanted(name: &str, size: usize) -> bool {
    let (folder, file) =
        name.rsplit_once('/').map_or(("", name), |(folder, file)| (&name[..=folder.len()], file));
    if OF_FEW.contains(&name) || name.contains("_cj") {
        return false;
    }
    let Some(base) = file.strip_suffix(".res") else {
        if file.ends_with(".cnv") {
            return size <= LARGEST_TABLE;
        }
        // Words of languages without spaces, and checks for names that look alike.
        return file == NAMES || ![".dict", ".lstm", ".cfu", ".spp"].iter().any(|end| file.ends_with(end));
    };
    if folder == "rbnf/" || folder == "translit/" {
        return matches!(base, "root" | "en" | "res_index" | "pool");
    }
    let mut parts = base.split('_');
    let language = parts.next().unwrap_or_default();
    let is_language = BY_LANGUAGE.contains(&folder)
        && matches!(language.len(), 2 | 3)
        && language.bytes().all(|b| b.is_ascii_lowercase());
    !is_language || matches!(base, "en" | "en_US" | "en_US_POSIX" | "en_001")
}

/// A package, and the large tables that were in it, each with the name of its file.
pub struct Small {
    pub package: Vec<u8>,
    pub tables: Vec<(String, Vec<u8>)>,
}

/// Leaves the items out that an app in English does not need.
pub fn shrink(data: &[u8]) -> Result<Small> {
    let word = |at: usize| -> Result<usize> {
        let bytes = data.get(at..at + 4).ok_or("the package of ICU is cut off")?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    if data.get(2..4) != Some(&MAGIC) || data.get(12..16) != Some(b"CmnD") || data[8] != 0 {
        return Err("this is no data package of ICU for little endian processors".into());
    }
    let table = usize::from(u16::from_le_bytes([data[0], data[1]]));
    let count = word(table)?;
    let (mut items, mut tables) = (Vec::new(), Vec::new());
    for n in 0..count {
        let place = |n: usize| -> Result<(usize, usize)> {
            Ok((table + word(table + 4 + n * 8)?, table + word(table + 8 + n * 8)?))
        };
        let (name_at, at) = place(n)?;
        let end = if n + 1 < count { place(n + 1)?.1 } else { data.len() };
        let name = data.get(name_at..).and_then(|rest| rest.split(|b| *b == 0).next());
        let name = std::str::from_utf8(name.unwrap_or_default()).map_err(|e| e.to_string())?;
        let body = data.get(at..end).ok_or("an item of ICU is cut off")?;
        let short = name.split_once('/').map_or(name, |(_, rest)| rest);
        if is_wanted(short, body.len()) {
            items.push((name, body));
        } else if short.ends_with(".cnv") {
            tables.push((short.to_owned(), body.to_vec()));
        }
    }
    let mut names = Vec::new();
    let head = 4 + items.len() * 8;
    let name_places: Vec<usize> = items
        .iter()
        .map(|(name, _)| {
            let at = head + names.len();
            names.extend(name.bytes().chain([0]));
            at
        })
        .collect();
    let mut at = (table + head + names.len()).next_multiple_of(STEP) - table;
    let mut out = data[..table].to_vec();
    out.extend((items.len() as u32).to_le_bytes());
    for ((_, body), name) in items.iter().zip(name_places) {
        out.extend((name as u32).to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        at = (at + body.len()).next_multiple_of(STEP);
    }
    out.extend(names);
    for (_, body) in items {
        out.resize(out.len().next_multiple_of(STEP), 0);
        out.extend(body);
    }
    Ok(Small { package: out, tables })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(items: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![32, 0, 0xda, 0x27, 20, 0, 0, 0, 0, 0, 2, 0];
        out.extend(b"CmnD");
        out.resize(32, 0);
        out.extend((items.len() as u32).to_le_bytes());
        let mut name = 4 + items.len() * 8;
        let mut at = (name + items.iter().map(|(n, _)| n.len() + 1).sum::<usize>()).next_multiple_of(16);
        for (text, body) in items {
            out.extend((name as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            name += text.len() + 1;
            at = (at + body.len()).next_multiple_of(16);
        }
        items.iter().for_each(|(name, _)| out.extend(name.bytes().chain([0])));
        for (_, body) in items {
            out.resize(out.len().next_multiple_of(16), 0);
            out.extend(*body);
        }
        out
    }

    #[test]
    fn english_and_the_rules_stay() {
        // Items lie at such places, so nothing comes between this one and the next.
        let large = [0; LARGEST_TABLE + STEP];
        let all: Vec<(&str, &[u8])> = vec![
            ("icudt72l/de.res", b"German"),
            ("icudt72l/en.res", b"English"),
            ("icudt72l/gb18030.cnv", &large),
            ("icudt72l/ibm-5347_P100-1998.cnv", b"Cyrillic"),
            ("icudt72l/curr/ja.res", b"yen"),
            ("icudt72l/curr/supplementalData.res", b"rules"),
            ("icudt72l/root.res", b"all of them"),
            ("icudt72l/uprops.icu", b"properties of characters"),
        ];
        let small = shrink(&package(&all)).unwrap();
        let left = [all[1], all[3], all[5], all[6], all[7]];
        assert!(
            small.package == package(&left),
            "the package is another one than one that was made of these items"
        );
        assert!(small.tables == [("gb18030.cnv".to_owned(), large.to_vec())]);
        assert!(shrink(&small.package[..40]).is_err() && shrink(b"no package").is_err());
    }
}
