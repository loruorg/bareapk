//! Takes the code of methods that nobody has used out of the DEX files of a platform folder, see [`bareapk_dex::parts`]. The
//! parts of `X.dex` are the files `X.dex.parts/0` and so on. The engine gets one when somebody calls a method in it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bareapk_dex::parts;

use super::code::Aligned;
use super::{Result, folder};

/// The places of code that lists name, by the name of the DEX file.
fn read(lists: &[String]) -> Result<BTreeMap<String, BTreeSet<u32>>> {
    let mut used: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for list in lists {
        let text = std::fs::read_to_string(list).map_err(|e| format!("cannot read {list}: {e}"))?;
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            let parts = line.split_once(' ').and_then(|(file, at)| Some((file, at.trim().parse().ok()?)));
            let (file, at) = parts.ok_or_else(|| format!("{list}: `{line}` is no name with an offset"))?;
            // The files in `rest` and `framework/optional` are whole, because an app gets one only when it needs it.
            if let Some(name) = file.strip_prefix("framework/").filter(|name| !name.contains('/')) {
                used.entry(name.to_owned()).or_default().insert(at);
            }
        }
    }
    Ok(used)
}

/// Cuts all DEX files. Each line of a list has the name of a file and the offset of code that stays, as
/// `Runtime::used_methods` gives them.
pub fn run(platform: &Path, lists: &[String]) -> Result<()> {
    let mut used = read(lists)?;
    let code = platform.join("framework");
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&code)? {
        names.extend(entry?.file_name().into_string().ok().filter(|name| name.ends_with(".dex")));
    }
    names.sort();
    if let Some(other) = used.keys().find(|name| !names.contains(name)) {
        return Err(format!("{} has no file {other}", code.display()).into());
    }
    for name in names {
        let used = used.remove(&name).unwrap_or_default();
        let place = code.join(format!("{name}.parts"));
        if place.exists() {
            return Err(format!("{name} is cut already").into());
        }
        let mut dex = Aligned::new(&std::fs::read(code.join(&name))?);
        let missing = RefCell::new(used.clone());
        let keep = |at: u32| {
            missing.borrow_mut().remove(&at);
            used.contains(&at)
        };
        let parts = parts::cut(dex.bytes_mut(), keep).map_err(|e| format!("{name}: {e}"))?;
        if let Some(at) = missing.borrow().first() {
            return Err(format!("{name} has no code at {at}. The list is for another file").into());
        }
        for (part, bytes) in &parts {
            folder::write(&place.join(part.to_string()), bytes)?;
        }
        folder::write(&code.join(&name), dex.bytes())?;
        let cut: usize = parts.values().map(Vec::len).sum();
        println!("{name}: {} methods stay, {cut} bytes are in {} parts", used.len(), parts.len());
    }
    Ok(())
}
