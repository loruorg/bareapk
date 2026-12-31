//! Makes `resources.arsc` small: English, one density, and no watches, cars or tablets.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::Result;

const STRING_POOL: u16 = 0x0001;
const TABLE: u16 = 0x0002;
const PACKAGE: u16 = 0x0200;
const TYPE: u16 = 0x0201;
const TYPE_SPEC: u16 = 0x0202;

const NO_ENTRY: u32 = u32::MAX;
const NO_ENTRY_16: u16 = u16::MAX;
const SPARSE: u8 = 1;
const OFFSET_16: u8 = 2;
const COMPLEX: u16 = 1;
const COMPACT: u16 = 8;
/// `Res_value` of a text in the pool of the table.
const STRING: u8 = 3;
/// Densities that are none: a picture for each screen, and one that is never scaled.
const ANY: u16 = 0xfffe;
const NONE: u16 = 0xffff;
/// Place of the offset of the names in the head of a package.
const KEYS: usize = 276;
/// Place of the configuration in the chunk of a type.
const CONFIG: usize = 20;
/// From this width on a screen is that of a tablet.
const TABLET: u16 = 600;

/// A table and the files of its package that it names.
pub struct Small {
    pub table: Vec<u8>,
    pub files: BTreeSet<String>,
}

fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    let bytes = data.get(at..at + 2).ok_or_else(|| format!("the table ends before {at}"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).ok_or_else(|| format!("the table ends before {at}"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn put(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// The chunks in a part of the table, each with its kind.
fn chunks(data: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    let (mut at, mut out) = (0, Vec::new());
    while at < data.len() {
        let len = u32_at(data, at + 4)? as usize;
        let chunk = data.get(at..at + len).filter(|_| len >= 8).ok_or("a chunk of the table is cut off")?;
        out.push((u16_at(data, at)?, chunk));
        at += len;
    }
    Ok(out)
}

/// The entries of a type for one configuration.
struct Variant {
    header: Vec<u8>,
    entry_count: usize,
    entries: BTreeMap<usize, Vec<u8>>,
}

impl Variant {
    fn read(chunk: &[u8]) -> Result<Self> {
        let (header_len, flags) = (usize::from(u16_at(chunk, 2)?), chunk[9]);
        let (count, start) = (u32_at(chunk, 12)? as usize, u32_at(chunk, 16)? as usize);
        let mut places = Vec::new();
        for n in 0..count {
            let place = if flags & SPARSE != 0 {
                let at = header_len + n * 4;
                Some((usize::from(u16_at(chunk, at)?), usize::from(u16_at(chunk, at + 2)?) * 4))
            } else if flags & OFFSET_16 != 0 {
                let offset = u16_at(chunk, header_len + n * 2)?;
                (offset != NO_ENTRY_16).then_some((n, usize::from(offset) * 4))
            } else {
                let offset = u32_at(chunk, header_len + n * 4)?;
                (offset != NO_ENTRY).then_some((n, offset as usize))
            };
            places.extend(place);
        }
        let mut entries = BTreeMap::new();
        for (index, offset) in places {
            let at = start + offset;
            let (size, flags) = (usize::from(u16_at(chunk, at)?), u16_at(chunk, at + 2)?);
            let len = if flags & COMPACT != 0 {
                8
            } else if flags & COMPLEX != 0 {
                size + u32_at(chunk, at + 12)? as usize * 12
            } else {
                size + 8
            };
            entries.insert(index, chunk.get(at..at + len).ok_or("an entry is cut off")?.to_vec());
        }
        let entry_count = if flags & SPARSE != 0 { 0 } else { count };
        Ok(Self { header: chunk[..header_len].to_vec(), entry_count, entries })
    }

    fn config(&self) -> &[u8] {
        &self.header[CONFIG..]
    }

    fn density(&self) -> u16 {
        u16_at(self.config(), 14).unwrap_or(0)
    }

    /// Whether a phone in English can need it.
    fn fits(&self) -> bool {
        let config = self.config();
        let byte = |at: usize| config.get(at).copied().unwrap_or(0);
        let is_zero = |from: usize, to: usize| (from..to).all(|at| byte(at) == 0);
        let language =
            is_zero(8, 12) || (&config[8..10] == b"en" && matches!(&config[10..12], b"\0\0" | b"US"));
        let (layout, mode) = (byte(28), byte(29));
        is_zero(4, 8)
            && language
            // Another script or variant of the language.
            && is_zero(36, 48)
            // Normal and small screens, from left to right.
            && layout & 0x0f <= 2
            && layout >> 6 != 2
            // A device in the hand.
            && mode & 0x0f <= 1
            && u16_at(config, 30).unwrap_or(0) < TABLET
            && u16_at(config, 32).unwrap_or(0) < TABLET
            // Not a round one.
            && byte(48) & 3 != 2
    }

    /// Everything in the configuration but the density.
    fn others(&self) -> Vec<u8> {
        let mut config = self.config().to_vec();
        config[14..16].fill(0);
        config
    }

    /// Calls `f` with the place of each text in an entry.
    fn texts(entry: &[u8], mut f: impl FnMut(usize)) -> Result<()> {
        let (size, flags) = (usize::from(u16_at(entry, 0)?), u16_at(entry, 2)?);
        if flags & COMPACT != 0 {
            if flags >> 8 == u16::from(STRING) {
                f(4);
            }
        } else if flags & COMPLEX != 0 {
            (size..entry.len()).step_by(12).filter(|at| entry[at + 7] == STRING).for_each(|at| f(at + 8));
        } else if entry[size + 3] == STRING {
            f(size + 4);
        }
        Ok(())
    }

    fn write(&self, spec_count: usize, out: &mut Vec<u8>) {
        let count = self.entry_count.max(spec_count);
        let (mut offsets, mut body) = (vec![NO_ENTRY; count], Vec::<u8>::new());
        // Equal values are there once.
        let mut known: HashMap<&[u8], u32> = HashMap::new();
        for (index, entry) in &self.entries {
            offsets[*index] = *known.entry(entry).or_insert_with(|| {
                let at = body.len() as u32;
                body.extend(entry);
                at
            });
        }
        let from = out.len();
        out.extend(&self.header);
        let start = (self.header.len() + count * 4) as u32;
        out[from + 9] = 0;
        put(out, from + 4, start + body.len() as u32);
        put(out, from + 12, count as u32);
        put(out, from + 16, start);
        out.extend(offsets.iter().flat_map(|offset| offset.to_le_bytes()));
        out.extend(body);
    }
}

/// The texts of the table. Those with styles are the first ones.
struct Pool<'a> {
    flags: u32,
    texts: Vec<&'a [u8]>,
    styles: Vec<Vec<[u32; 3]>>,
}

impl<'a> Pool<'a> {
    fn read(chunk: &'a [u8]) -> Result<Self> {
        let header = usize::from(u16_at(chunk, 2)?);
        let field = |at: usize| u32_at(chunk, at).map(|v| v as usize);
        let (count, style_count, flags) = (field(8)?, field(12)?, u32_at(chunk, 16)?);
        let (texts_at, styles_at) = (field(20)?, field(24)?);
        let end = if style_count > 0 { styles_at } else { chunk.len() };
        let places = (0..count).map(|n| Ok(texts_at + field(header + n * 4)?)).collect::<Result<Vec<_>>>()?;
        // A text goes on up to the next one.
        let mut borders: Vec<usize> = places.iter().copied().chain([end]).collect();
        borders.sort_unstable();
        borders.dedup();
        let text = |at: &usize| {
            let next = borders[borders.partition_point(|border| border <= at).min(borders.len() - 1)];
            chunk.get(*at..next).ok_or("a text of the table is cut off".into())
        };
        let texts = places.iter().map(text).collect::<Result<_>>()?;
        let mut styles = Vec::new();
        for n in 0..style_count {
            let (mut at, mut spans) = (styles_at + field(header + (count + n) * 4)?, Vec::new());
            while u32_at(chunk, at)? != NO_ENTRY {
                spans.push([u32_at(chunk, at)?, u32_at(chunk, at + 4)?, u32_at(chunk, at + 8)?]);
                at += 12;
            }
            styles.push(spans);
        }
        Ok(Self { flags, texts, styles })
    }

    /// The text as UTF-8, if it is short.
    fn short(&self, index: u32) -> Option<String> {
        const UTF8: u32 = 1 << 8;
        let raw = *self.texts.get(index as usize)?;
        if self.flags & UTF8 != 0 {
            let len = usize::from(*raw.get(1)?);
            return (raw[0] < 0x80 && len < 0x80)
                .then(|| String::from_utf8(raw.get(2..2 + len)?.to_vec()).ok())?;
        }
        let len = usize::from(u16_at(raw, 0).ok()?);
        let units = raw.get(2..2 + len * 2)?.as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit));
        String::from_utf16(&units.collect::<Vec<_>>()).ok()
    }

    /// Writes the texts that are used. The result has the new number of each.
    fn write(&self, used: &BTreeSet<u32>, out: &mut Vec<u8>) -> HashMap<u32, u32> {
        const SORTED: u32 = 1;
        let is_styled = |index: &u32| (*index as usize) < self.styles.len();
        let tags = used.iter().filter(|i| is_styled(i)).flat_map(|i| &self.styles[*i as usize]).map(|s| s[0]);
        let all: BTreeSet<u32> = used.iter().copied().chain(tags).collect();
        let numbers: HashMap<u32, u32> = all.iter().zip(0..).map(|(old, new)| (*old, new)).collect();
        let styled: Vec<u32> = all.iter().copied().filter(is_styled).collect();
        let (mut texts, mut styles, mut places) = (Vec::new(), Vec::<u32>::new(), Vec::new());
        for index in &all {
            places.push(texts.len() as u32);
            texts.extend(self.texts[*index as usize]);
        }
        texts.resize(texts.len().next_multiple_of(4), 0);
        for index in &styled {
            places.push(styles.len() as u32 * 4);
            styles.extend(self.styles[*index as usize].iter().flat_map(|s| [numbers[&s[0]], s[1], s[2]]));
            styles.push(NO_ENTRY);
        }
        if !styled.is_empty() {
            styles.extend([NO_ENTRY; 2]);
        }
        let texts_at = 28 + places.len() as u32 * 4;
        let styles_at = texts_at + texts.len() as u32;
        out.extend(STRING_POOL.to_le_bytes());
        out.extend(28u16.to_le_bytes());
        let header = [
            styles_at + styles.len() as u32 * 4,
            all.len() as u32,
            styled.len() as u32,
            self.flags & !SORTED,
            texts_at,
            if styled.is_empty() { 0 } else { styles_at },
        ];
        out.extend(header.iter().chain(&places).flat_map(|word| word.to_le_bytes()));
        out.extend(texts);
        out.extend(styles.iter().flat_map(|word| word.to_le_bytes()));
        numbers
    }
}

/// Leaves one of several pictures that differ only in their density: the one for `wish`, else the next larger one, else the
/// largest.
fn choose(variants: &mut [Variant], wish: u16) {
    let mut best: HashMap<(Vec<u8>, usize), u16> = HashMap::new();
    let is_scaled = |density: u16| !matches!(density, 0 | ANY | NONE);
    let rank = |density: u16| (density < wish, density.abs_diff(wish));
    for variant in variants.iter().filter(|v| is_scaled(v.density())) {
        for index in variant.entries.keys() {
            let known = best.entry((variant.others(), *index)).or_insert(variant.density());
            if rank(variant.density()) < rank(*known) {
                *known = variant.density();
            }
        }
    }
    for variant in variants.iter_mut().filter(|v| is_scaled(v.density())) {
        let (others, density) = (variant.others(), variant.density());
        variant.entries.retain(|index, _| best[&(others.clone(), *index)] == density);
    }
}

/// A part of a package: bytes that stay, or a type.
enum Part<'a> {
    Same(&'a [u8]),
    Type { number: u8, entry_count: usize, variants: Vec<Variant> },
}

struct Package<'a> {
    number: u32,
    /// The names of the values.
    keys: Pool<'a>,
    parts: Vec<Part<'a>>,
}

impl<'a> Package<'a> {
    fn read(chunk: &'a [u8], density: u16) -> Result<Self> {
        let header = usize::from(u16_at(chunk, 2)?);
        let mut parts = vec![Part::Same(&chunk[..header])];
        for (kind, chunk) in chunks(&chunk[header..])? {
            match (kind, parts.last_mut()) {
                (TYPE, Some(Part::Type { variants, .. })) => {
                    let variant = Variant::read(chunk)?;
                    variants.extend(variant.fits().then_some(variant));
                }
                (TYPE, _) => return Err("a type of the table has no specification".into()),
                _ => parts.push(Part::Same(chunk)),
            }
            if kind == TYPE_SPEC {
                let entry_count = u32_at(chunk, 12)? as usize;
                parts.push(Part::Type { number: chunk[8], entry_count, variants: Vec::new() });
            }
        }
        for part in &mut parts {
            if let Part::Type { variants, .. } = part {
                choose(variants, density);
            }
        }
        let keys = chunk.get(u32_at(chunk, KEYS)? as usize..).ok_or("the table has no names of values")?;
        let keys = Pool::read(&keys[..u32_at(keys, 4)? as usize])?;
        Ok(Self { number: u32_at(chunk, 8)?, keys, parts })
    }
}

/// A table with only what fits to a phone in English.
pub struct Table<'a> {
    header: &'a [u8],
    pool: Pool<'a>,
    packages: Vec<Package<'a>>,
}

impl<'a> Table<'a> {
    pub fn read(table: &'a [u8], density: u16) -> Result<Self> {
        if u16_at(table, 0)? != TABLE {
            return Err("this is no resource table".into());
        }
        let (header, body) = table.split_at(usize::from(u16_at(table, 2)?));
        let parts = chunks(body)?;
        let pool = parts.iter().find(|(kind, _)| *kind == STRING_POOL).ok_or("the table has no texts")?;
        let packages = parts.iter().filter(|(kind, _)| *kind == PACKAGE);
        let packages = packages.map(|(_, chunk)| Package::read(chunk, density)).collect::<Result<_>>()?;
        Ok(Self { header, pool: Pool::read(pool.1)?, packages })
    }

    /// All values with their number, those for other configurations too.
    pub fn values(&self) -> impl Iterator<Item = (u32, &[u8])> {
        self.packages.iter().flat_map(|package| {
            package.parts.iter().flat_map(|part| {
                let (number, variants) = match part {
                    Part::Type { number, variants, .. } => (*number, &variants[..]),
                    Part::Same(_) => (0, &[][..]),
                };
                let first = package.number << 24 | u32::from(number) << 16;
                let entries = variants.iter().flat_map(|variant| &variant.entries);
                entries.map(move |(index, entry)| (first | *index as u32, &entry[..]))
            })
        })
    }

    /// The name of a value, for example `Theme.Material`.
    pub fn name(&self, id: u32, value: &[u8]) -> Option<String> {
        let is_compact = u16_at(value, 2).ok()? & COMPACT != 0;
        let key = if is_compact { u16_at(value, 0).ok()?.into() } else { u32_at(value, 4).ok()? };
        self.packages.iter().find(|package| package.number == id >> 24)?.keys.short(key)
    }

    /// The file of the package that a value names.
    pub fn file(&self, value: &[u8]) -> Option<String> {
        let mut out = None;
        Variant::texts(value, |at| out = u32_at(value, at).ok()).ok()?;
        self.pool.short(out?).filter(|text| text.starts_with("res/"))
    }

    /// Takes out the files that `is_wanted` does not want. It gets the number of the value and the name. All other values stay.
    pub fn retain_files(&mut self, is_wanted: impl Fn(u32, &str) -> bool) {
        let is_gone = |id: u32, value: &[u8]| self.file(value).is_some_and(|file| !is_wanted(id, &file));
        let gone: BTreeSet<u32> =
            self.values().filter(|(id, value)| is_gone(*id, value)).map(|(id, _)| id).collect();
        for package in &mut self.packages {
            for part in &mut package.parts {
                let Part::Type { number, variants, .. } = part else { continue };
                let first = package.number << 24 | u32::from(*number) << 16;
                for variant in variants {
                    variant.entries.retain(|index, _| !gone.contains(&(first | *index as u32)));
                }
            }
        }
    }

    fn entries(&mut self) -> impl Iterator<Item = &mut Vec<u8>> {
        let parts = self.packages.iter_mut().flat_map(|package| &mut package.parts);
        parts
            .flat_map(|part| match part {
                Part::Type { variants, .. } => &mut variants[..],
                Part::Same(_) => &mut [],
            })
            .flat_map(|variant| variant.entries.values_mut())
    }

    pub fn write(mut self) -> Result<Small> {
        let mut used = BTreeSet::new();
        for entry in self.entries() {
            Variant::texts(entry, |at| used.extend(u32_at(entry, at)))?;
        }
        let texts = used.iter().filter_map(|index| self.pool.short(*index));
        let files = texts.filter(|text| text.starts_with("res/")).collect();
        let mut out = self.header.to_vec();
        let numbers = self.pool.write(&used, &mut out);
        for entry in self.entries() {
            let mut places = Vec::new();
            Variant::texts(entry, |at| places.push(at))?;
            for at in places {
                let new = numbers[&u32_at(entry, at)?];
                put(entry, at, new);
            }
        }
        for package in &self.packages {
            let from = out.len();
            for part in &package.parts {
                match part {
                    Part::Same(bytes) => out.extend(*bytes),
                    Part::Type { entry_count, variants, .. } => {
                        let full = variants.iter().filter(|variant| !variant.entries.is_empty());
                        full.for_each(|variant| variant.write(*entry_count, &mut out));
                    }
                }
            }
            let len = (out.len() - from) as u32;
            put(&mut out, from + 4, len);
        }
        let len = out.len() as u32;
        put(&mut out, 4, len);
        Ok(Small { table: out, files })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use bareapk_apk::res::{ApkAssets, AssetManager, Config, Usage};
    use bareapk_apk::zip::Archive;

    use super::*;

    fn text(assets: &mut AssetManager, name: &str) -> Option<String> {
        let id = assets.find(name, "", "com.example.app")?;
        let mut value = assets.value(id, false, 0)?;
        assets.resolve(&mut value)?;
        assets.text(&value).or_else(|| value.value.to_text())
    }

    #[test]
    fn english_stays_the_same_and_german_goes() {
        const NAMES: [&str; 6] =
            ["string/plain", "string/alias", "string/hello", "dimen/space", "integer/count", "color/blue"];
        for encoding in ["plain", "sparse", "compact"] {
            let file = format!("../crates/bareapk-apk/src/res/fixtures/app-{encoding}.zip");
            let apk = Archive::open(Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap();
            let old = apk.read_name("resources.arsc").unwrap();
            let small = Table::read(&old, 320).unwrap().write().unwrap();
            assert!(small.table.len() < old.len(), "{encoding}: {} of {}", small.table.len(), old.len());
            assert!(small.files.iter().all(|name| apk.contains(name)), "{:?}", small.files);
            let open = |table: Vec<u8>, locale: &str| {
                let mut assets = AssetManager::new();
                assets
                    .set_apks(vec![Arc::new(ApkAssets::from_table(table.into(), Usage::default()).unwrap())]);
                let mut config = Config::default();
                (config.smallest_width_dp, config.density, config.sdk) = (411, 320, 34);
                config.set_locale(locale);
                assets.set_config(config);
                assets
            };
            let (mut before, mut after) = (open(old.to_vec(), "en-US"), open(small.table.clone(), "en-US"));
            for name in NAMES {
                let old = text(&mut before, name);
                assert!(old.is_some() && old == text(&mut after, name), "{encoding}: {name} was {old:?}");
            }
            let hello = after.find("string/hello", "", "com.example.app").unwrap();
            let value = after.value(hello, false, 0).unwrap();
            assert_eq!(after.pool(0).unwrap().spans(value.value.data).len(), 1, "the bold word");
            assert_eq!(
                text(&mut open(small.table, "de-AT"), "string/hello"),
                text(&mut after, "string/hello")
            );
        }
    }
}
