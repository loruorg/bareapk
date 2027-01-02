//! Resource tables.

use super::{Pool, chunk, words};
use crate::res::kind;

const TABLE: u16 = 0x0002;
const PACKAGE: u16 = 0x0200;
const TYPE: u16 = 0x0201;
const TYPE_SPEC: u16 = 0x0202;
/// The package of an app.
const APP: u32 = 0x7f;
/// The length of a configuration.
const CONFIG: usize = 64;
/// Place of the density in a configuration.
const DENSITY: usize = 14;
const NO_ENTRY: u32 = u32::MAX;

/// What a resource has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content<'a> {
    /// A text, or the path of a file in the APK.
    Text(&'a str),
    /// With its opacity first.
    Color(u32),
}

/// A resource with one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resource<'a> {
    /// Such as `string`.
    pub kind: &'a str,
    pub name: &'a str,
    /// The dots per inch of a picture. 0 for a value that fits each screen.
    pub density: u16,
    pub content: Content<'a>,
}

/// Writes the table of a package. The IDs begin at `0x7f010000`. Each kind has the next number, in the order in which they come, and
/// so has each resource of a kind.
pub fn resources(package: &str, all: &[Resource<'_>]) -> Vec<u8> {
    let (mut values, mut kinds, mut names) = (Pool::default(), Pool::default(), Pool::default());
    all.iter().for_each(|one| {
        kinds.index(one.kind);
    });
    let mut types = Vec::new();
    for (number, kind) in kinds.0.iter().enumerate() {
        let own: Vec<&Resource<'_>> = all.iter().filter(|one| one.kind == kind).collect();
        types.extend(type_chunks(number as u32 + 1, &own, &mut values, &mut names));
    }
    let (kinds, names) = (kinds.chunk(), names.chunk());
    let mut header = words(&[APP]);
    let mut name: Vec<u16> = package.encode_utf16().take(127).collect();
    name.resize(128, 0);
    header.extend(name.iter().flat_map(|unit| unit.to_le_bytes()));
    // The header and its four numbers, and the one for packages that came together.
    let at = 8 + header.len() as u32 + 20;
    header.extend(words(&[at, 0, at + kinds.len() as u32, 0, 0]));
    let package = chunk(PACKAGE, &header, &[kinds, names, types].concat());
    chunk(TABLE, &words(&[1]), &[values.chunk(), package].concat())
}

fn type_chunks(number: u32, own: &[&Resource<'_>], values: &mut Pool, names: &mut Pool) -> Vec<u8> {
    let count = own.len() as u32;
    let mut out = chunk(TYPE_SPEC, &words(&[number, count]), &words(&vec![0; own.len()]));
    let mut densities: Vec<u16> = own.iter().map(|one| one.density).collect();
    densities.sort_unstable();
    densities.dedup();
    for density in densities {
        let (mut offsets, mut entries) = (Vec::new(), Vec::new());
        for one in own {
            if one.density != density {
                offsets.push(NO_ENTRY);
                continue;
            }
            offsets.push(entries.len() as u32);
            let (kind, data) = match one.content {
                Content::Text(text) => (kind::STRING, values.index(text)),
                Content::Color(color) => (kind::INT_COLOR_ARGB8, color),
            };
            entries.extend([8, 0, 0, 0]);
            entries.extend(names.index(one.name).to_le_bytes());
            entries.extend([8, 0, 0, kind]);
            entries.extend(data.to_le_bytes());
        }
        let mut config = vec![0; CONFIG];
        config[..4].copy_from_slice(&(CONFIG as u32).to_le_bytes());
        config[DENSITY..DENSITY + 2].copy_from_slice(&density.to_le_bytes());
        // The header has 8 bytes of each chunk, the number of the type, two counts and the configuration.
        let at = 8 + 12 + CONFIG as u32 + 4 * count;
        let header = [words(&[number, count, at]), config].concat();
        out.extend(chunk(TYPE, &header, &[words(&offsets), entries].concat()));
    }
    out
}
