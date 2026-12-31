//! `resources.arsc`: packages, their types, and the entries for each configuration.

use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use bytes::Bytes;

use super::chunk::{self, Chunk};
use super::config::Config;
use super::pool::StringPool;
use super::value::Value;
use crate::{Error, Result, le};

const WHAT: &str = "resource table";
const APP: u8 = 0x7f;
const FRAMEWORK: u8 = 0x01;
const NO_ENTRY: u32 = u32::MAX;

const SPARSE: u8 = 1;
const OFFSET_16: u8 = 2;

/// Places of the configuration in the chunk of a variant, and of the language in the configuration.
const CONFIG: usize = 20;
const LANGUAGE: usize = 8;

const ENTRY_COMPLEX: u16 = 1;
const ENTRY_PUBLIC: u16 = 2;
const ENTRY_COMPACT: u16 = 8;

/// What a package is used for. It changes how its number is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Part of the platform.
    pub system: bool,
    /// Loaded as a shared library, although it is an app.
    pub library: bool,
    /// Added by the app with a `ResourcesLoader`. Its values win against equal configurations.
    pub loader: bool,
}

#[derive(Debug, Default)]
pub struct Table {
    /// The texts of all values.
    pub pool: StringPool,
    pub packages: Vec<Package>,
}

#[derive(Debug)]
pub struct Package {
    /// The number of the compiler. 0 for a shared library.
    pub id: u8,
    pub name: String,
    pub usage: Usage,
    /// Whether the number is chosen when the package is loaded.
    pub dynamic: bool,
    type_offset: u8,
    pub(super) types: StringPool,
    pub(super) keys: StringPool,
    /// By type number, from 1.
    specs: Vec<Option<Box<TypeSpec>>>,
    /// What fits to the configurations that are in use. An app has many asset managers with the same one.
    known: Mutex<Vec<(Config, Weak<Fitting>)>>,
    /// Libraries that this package uses, with the numbers that the compiler gave them.
    pub libraries: Vec<(String, u8)>,
    /// IDs of an SDK in development, and their final IDs.
    pub aliases: Vec<(u32, u32)>,
}

/// A type such as `string` or `layout`.
#[derive(Debug)]
pub(super) struct TypeSpec {
    /// The whole table.
    data: Bytes,
    /// Place in the table. For each entry it says in which parts of the configuration its values differ.
    flags: Option<u32>,
    entry_count: u32,
    /// Places in the table. A platform has thousands of variants, so each is read when somebody asks for it.
    variants: Vec<u32>,
}

/// For each type, the variants that match a configuration. A type is looked through when somebody asks for it first, because
/// an app uses a few of them.
#[derive(Debug, Default)]
pub(super) struct Fitting {
    config: Config,
    types: Box<[OnceLock<Box<[Place]>>]>,
}

/// Where a table has the entries of a type for one configuration.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    config: Config,
    at: u32,
    len: u32,
    entry_count: u32,
    entries: u32,
    offsets: u16,
    flags: u8,
}

/// The entries of a type for one configuration.
#[derive(Clone, Copy, Debug)]
pub(super) struct Variant<'a> {
    pub config: Config,
    table: &'a Bytes,
    /// Place in the table.
    at: usize,
    data: &'a [u8],
    flags: u8,
    entry_count: u32,
    offsets: usize,
    entries: usize,
}

/// An entry of a type: a value, or a bag of values.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub key: u32,
    pub public: bool,
    pub content: Content,
}

#[derive(Clone, Debug)]
pub(super) enum Content {
    Value(Value),
    Bag(RawBag),
}

/// A style, array, attribute or plural as it is in the table.
#[derive(Clone, Debug)]
pub(super) struct RawBag {
    pub parent: u32,
    pairs: Bytes,
}

impl RawBag {
    pub fn len(&self) -> usize {
        self.pairs.len() / 12
    }

    pub fn iter(&self) -> impl Iterator<Item = (u32, Value)> + '_ {
        self.pairs.as_chunks::<12>().0.iter().filter_map(|pair| {
            let name = u32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]);
            Some((name, Value::read(pair, 4)?))
        })
    }
}

fn package_name(data: &[u8], at: usize) -> String {
    let units = data.get(at..at + 256).unwrap_or_default().as_chunks::<2>().0;
    let units = units.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0);
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect()
}

impl Table {
    pub fn new(data: &Bytes, usage: Usage) -> Result<Self> {
        let bad = |detail: &str| Error::malformed(WHAT, detail);
        let root = Chunk::read(data, 0, data.len()).ok_or_else(|| bad("header is cut off"))?;
        if root.kind != chunk::TABLE {
            return Err(bad(&format!("the file starts with chunk {:#06x}", root.kind)));
        }
        let mut out = Self::default();
        let mut children = root.children(data);
        for child in children.by_ref() {
            match child.kind {
                chunk::STRING_POOL if out.pool.is_empty() => out.pool = StringPool::read(data, &child)?,
                chunk::PACKAGE => out.packages.push(Package::read(data, &child, usage)?),
                _ => {}
            }
        }
        if !children.complete && out.packages.is_empty() {
            return Err(bad("a chunk is damaged"));
        }
        Ok(out)
    }

    pub fn package(&self, id: u8) -> Option<&Package> {
        self.packages.iter().find(|p| p.id == id)
    }
}

impl Package {
    fn read(data: &Bytes, chunk: &Chunk, usage: Usage) -> Result<Self> {
        let field = |o| le::u32(data, chunk.at + o).filter(|_| o + 4 <= chunk.header_len);
        let (Some(id), Some(types_at), Some(keys_at)) = (field(8), field(268), field(276)) else {
            return Err(Error::malformed(WHAT, "package header is cut off"));
        };
        let id = u8::try_from(id).map_err(|_| Error::malformed(WHAT, format!("package number {id}")))?;
        let name = package_name(data, chunk.at + 12);
        let bad = |detail: String| Error::malformed(WHAT, format!("package {name}: {detail}"));
        let type_offset = field(284).unwrap_or_default();
        let mut out = Self {
            id,
            usage,
            dynamic: id == 0 || (id == APP && usage.library),
            type_offset: u8::try_from(type_offset).map_err(|_| bad(format!("type offset {type_offset}")))?,
            types: StringPool::default(),
            keys: StringPool::default(),
            specs: Vec::new(),
            known: Mutex::default(),
            libraries: Vec::new(),
            aliases: Vec::new(),
            name: name.clone(),
        };
        let mut children = chunk.children(data);
        for child in children.by_ref() {
            match child.kind {
                chunk::STRING_POOL if child.at == chunk.at + types_at as usize => {
                    out.types = StringPool::read(data, &child)?;
                }
                chunk::STRING_POOL if child.at == chunk.at + keys_at as usize => {
                    out.keys = StringPool::read(data, &child)?;
                }
                chunk::TYPE_SPEC => out.add_spec(data, &child).map_err(bad)?,
                chunk::TYPE => out.add_variant(data, &child).map_err(bad)?,
                chunk::LIBRARY => {
                    let count = le::u32(data, child.at + 8).unwrap_or_default() as usize;
                    let body = data.get(child.body()..child.end()).unwrap_or_default();
                    for entry in body.as_chunks::<260>().0.iter().take(count) {
                        let id = le::u32(entry, 0).unwrap_or_default();
                        let id = u8::try_from(id).map_err(|_| bad(format!("library number {id}")))?;
                        out.libraries.push((package_name(entry, 4), id));
                    }
                }
                chunk::STAGED_ALIAS if id == FRAMEWORK => {
                    let count = le::u32(data, child.at + 8).unwrap_or_default() as usize;
                    let body = data.get(child.body()..child.end()).unwrap_or_default();
                    let pairs = body.as_chunks::<8>().0.iter().take(count);
                    let pair = |p: &[u8; 8]| (le::u32(p, 0).unwrap_or(0), le::u32(p, 4).unwrap_or(0));
                    out.aliases.extend(pairs.map(pair));
                    out.aliases.sort_unstable();
                }
                _ => {}
            }
        }
        if !children.complete {
            return Err(bad("a chunk is damaged".into()));
        }
        out.specs.iter_mut().flatten().for_each(|spec| spec.variants.shrink_to_fit());
        Ok(out)
    }

    fn add_spec(&mut self, data: &Bytes, chunk: &Chunk) -> Result<(), String> {
        let (id, count) = (data[chunk.at..].get(8).copied(), le::u32(data, chunk.at + 12));
        let (Some(id), Some(count)) = (id.filter(|id| *id != 0), count) else {
            return Err("a type has no number".into());
        };
        if id.checked_add(self.type_offset).is_none() || count > 0xffff {
            return Err(format!("type {id} has {count} entries"));
        }
        let slot = usize::from(id) - 1;
        if self.specs.len() <= slot {
            self.specs.resize_with(slot + 1, || None);
        }
        // A second one for the same type is ignored.
        if self.specs[slot].is_none() {
            let flags = chunk.body()..chunk.body() + count as usize * 4;
            // Some packers cut the flags off. Then nobody knows how the values vary, and the platform reads zeros.
            let flags = (flags.end <= chunk.end()).then_some(flags.start as u32);
            let (data, variants) = (data.clone(), Vec::new());
            self.specs[slot] = Some(Box::new(TypeSpec { data, flags, entry_count: count, variants }));
        }
        Ok(())
    }

    fn add_variant(&mut self, data: &Bytes, chunk: &Chunk) -> Result<(), String> {
        let id = data[chunk.at..].get(8).copied().unwrap_or(0);
        let bad = |detail: &str| format!("type {id}: {detail}");
        Variant::read(data, chunk).map_err(|detail| bad(&detail))?;
        let spec = usize::from(id).checked_sub(1).and_then(|n| self.specs.get_mut(n)?.as_mut());
        let spec = spec.ok_or_else(|| bad("its description is missing"))?;
        spec.variants.push(u32::try_from(chunk.at).map_err(|_| bad("the table is too large"))?);
        Ok(())
    }

    /// `index` counts types as resource IDs do, from 0.
    pub(super) fn spec(&self, index: u8) -> Option<&TypeSpec> {
        self.specs.get(usize::from(index.checked_sub(self.type_offset)?))?.as_deref()
    }

    /// The variants that match a configuration.
    pub(super) fn fitting(&self, config: &Config) -> Arc<Fitting> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.retain(|(_, fitting)| fitting.strong_count() > 0);
        let found = known.iter().find(|(of, _)| of == config).and_then(|(_, fitting)| fitting.upgrade());
        if let Some(fitting) = found {
            return fitting;
        }
        let types = self.specs.iter().map(|_| OnceLock::new()).collect();
        let out = Arc::new(Fitting { config: *config, types });
        known.push((*config, Arc::downgrade(&out)));
        out
    }

    /// The variants of a type that match the configuration of `fitting`, which [`fitting`](Self::fitting) gave.
    pub(super) fn places<'a>(&self, fitting: &'a Fitting, index: u8) -> &'a [Place] {
        let slot = index.checked_sub(self.type_offset).and_then(|n| fitting.types.get(usize::from(n)));
        let Some((slot, spec)) = slot.zip(self.spec(index)) else { return &[] };
        slot.get_or_init(|| spec.fitting(&fitting.config).collect())
    }

    /// Types with their numbers in resource IDs, from 1.
    pub(super) fn specs(&self) -> impl Iterator<Item = (u8, &TypeSpec)> {
        let offset = usize::from(self.type_offset);
        self.specs
            .iter()
            .enumerate()
            .filter_map(move |(n, spec)| Some(((n + offset + 1) as u8, spec.as_deref()?)))
    }

    /// The name of a type by its number in resource IDs, from 1.
    pub fn type_name(&self, number: u8) -> Option<String> {
        self.types.get(u32::from(number.checked_sub(self.type_offset)?.checked_sub(1)?))
    }

    /// The ID of an entry, without the number of the package.
    pub fn find(&self, type_name: &str, entry_name: &str) -> Option<u32> {
        let type_index = self.types.find(type_name)?;
        let spec = self.specs.get(type_index as usize)?.as_ref()?;
        let wanted = self.keys.encode(entry_name);
        // The entries of one type are few among all names of a platform. An entry has the same name in each configuration.
        let mut seen = vec![false; spec.entry_count as usize];
        let entry = spec.variants().find_map(|v| v.find_named(&self.keys, &wanted, &mut seen))?;
        Some((type_index + u32::from(self.type_offset) + 1) << 16 | u32::from(entry))
    }

    /// The configurations of all resources of this package.
    pub fn configs(&self) -> impl Iterator<Item = (u8, Config)> {
        self.specs().flat_map(|(number, spec)| spec.variants().map(move |v| (number, v.config)))
    }
}

/// A resource for one configuration, for lists of everything in a table.
#[derive(Clone, Debug)]
pub struct Listed {
    /// With the package number of the compiler.
    pub id: u32,
    pub kind: String,
    pub name: String,
    pub public: bool,
    pub config: Config,
    pub value: ListedValue,
}

#[derive(Clone, Debug)]
pub enum ListedValue {
    One(Value),
    /// The parent, and pairs of key and value.
    Bag(u32, Vec<(u32, Value)>),
}

impl Package {
    /// Every value of every resource. Damaged entries are left out.
    pub fn resources(&self) -> impl Iterator<Item = Listed> {
        self.specs().flat_map(move |(number, spec)| {
            let kind = self.type_name(number).unwrap_or_default();
            (0..spec.entry_count as u16).flat_map(move |n| {
                let kind = kind.clone();
                spec.variants().filter_map(move |variant| {
                    let entry = variant.get(n)?;
                    Some(Listed {
                        id: u32::from(self.id) << 24 | u32::from(number) << 16 | u32::from(n),
                        kind: kind.clone(),
                        name: self.keys.get(entry.key)?,
                        public: entry.public,
                        config: variant.config,
                        value: match entry.content {
                            Content::Value(value) => ListedValue::One(value),
                            Content::Bag(bag) => ListedValue::Bag(bag.parent, bag.iter().collect()),
                        },
                    })
                })
            })
        })
    }
}

impl TypeSpec {
    pub fn flags(&self, entry: u16) -> u32 {
        let known = self.flags.filter(|_| u32::from(entry) < self.entry_count);
        known.and_then(|at| le::u32(&self.data, at as usize + usize::from(entry) * 4)).unwrap_or_default()
    }

    fn variant(&self, at: u32) -> Option<Variant<'_>> {
        let chunk = Chunk::read(&self.data, at as usize, self.data.len())?;
        Variant::read(&self.data, &chunk).ok()
    }

    /// The variants that match a configuration. Most of a platform are for other languages, and two bytes of them tell that.
    fn fitting(&self, config: &Config) -> impl Iterator<Item = Place> {
        let is_spoken = |at: &&u32| {
            let language = self.data.get(**at as usize + CONFIG + LANGUAGE..).and_then(|d| d.first_chunk());
            language.is_none_or(|of| config.speaks(*of))
        };
        let variants = self.variants.iter().filter(is_spoken).filter_map(|at| self.variant(*at));
        variants.filter(|v| v.config.matches(config)).map(|v| v.place())
    }

    /// The entries at a place that a variant of this table gave.
    pub fn at(&self, place: &Place) -> Option<Variant<'_>> {
        let at = place.at as usize;
        Some(Variant {
            config: place.config,
            table: &self.data,
            at,
            data: self.data.get(at..at + place.len as usize)?,
            flags: place.flags,
            entry_count: place.entry_count,
            offsets: place.offsets.into(),
            entries: place.entries as usize,
        })
    }

    pub fn variants(&self) -> impl Iterator<Item = Variant<'_>> {
        self.variants.iter().filter_map(|at| self.variant(*at))
    }
}

impl<'a> Variant<'a> {
    fn read(table: &'a Bytes, chunk: &Chunk) -> Result<Self, String> {
        let data = table.get(chunk.at..chunk.end()).ok_or("the chunk is cut off")?;
        let flags = data.get(9).copied().unwrap_or(0);
        let field = |o| le::u32(data, o).ok_or("header is cut off");
        let (entry_count, entries) = (field(12)?, field(16)? as usize);
        let config = data.get(CONFIG..chunk.header_len).and_then(Config::read);
        let config = config.ok_or("configuration is cut off")?;
        let width = if flags & SPARSE != 0 || flags & OFFSET_16 == 0 { 4 } else { 2 };
        let offsets_end = chunk.header_len + entry_count as usize * width;
        if entry_count > 0xffff || offsets_end > entries || entries > data.len() || entries % 4 != 0 {
            return Err(format!("{entry_count} entries at {entries} do not fit"));
        }
        let (at, offsets) = (chunk.at, chunk.header_len);
        Ok(Self { config, table, at, data, flags, entry_count, offsets, entries })
    }

    /// The numbers in a table have at most 32 bits, and the length of a header has 16.
    fn place(&self) -> Place {
        Place {
            config: self.config,
            at: self.at as u32,
            len: self.data.len() as u32,
            entry_count: self.entry_count,
            entries: self.entries as u32,
            offsets: self.offsets as u16,
            flags: self.flags,
        }
    }

    /// Position of an entry in the chunk, if this configuration has it.
    pub fn offset(&self, entry: u16) -> Option<usize> {
        let at = |n: usize, width: usize| self.offsets + n * width;
        let offset = if self.flags & SPARSE != 0 {
            // Pairs of entry number and offset / 4, sorted by number.
            let pair = |n: usize| Some((le::u16(self.data, at(n, 4))?, le::u16(self.data, at(n, 4) + 2)?));
            let (mut low, mut high) = (0, self.entry_count as usize);
            while low < high {
                let middle = usize::midpoint(low, high);
                if pair(middle)?.0 < entry { low = middle + 1 } else { high = middle }
            }
            let (number, offset) = pair(low).filter(|_| low < self.entry_count as usize)?;
            if number != entry {
                return None;
            }
            usize::from(offset) * 4
        } else if u32::from(entry) >= self.entry_count {
            return None;
        } else {
            self.dense_offset(entry.into())?
        };
        self.entries.checked_add(offset)
    }

    fn dense_offset(&self, n: usize) -> Option<usize> {
        if self.flags & OFFSET_16 != 0 {
            let offset = le::u16(self.data, self.offsets + n * 2).filter(|o| *o != u16::MAX)?;
            return Some(usize::from(offset) * 4);
        }
        le::u32(self.data, self.offsets + n * 4).filter(|o| *o != NO_ENTRY).map(|o| o as usize)
    }

    /// Reads the entry at a position that [`offset`](Self::offset) gave.
    pub fn entry(&self, at: usize) -> Option<Entry> {
        if at % 4 != 0 {
            return None;
        }
        let (size, flags) = (le::u16(self.data, at)?, le::u16(self.data, at + 2)?);
        let word = le::u32(self.data, at + 4)?;
        let public = flags & ENTRY_PUBLIC != 0;
        if flags & ENTRY_COMPACT != 0 {
            let value = Value { kind: (flags >> 8) as u8, data: word };
            return Some(Entry { key: size.into(), public, content: Content::Value(value) });
        }
        let body = at + usize::from(size);
        if flags & ENTRY_COMPLEX == 0 {
            let value = Value::read(self.data, body).filter(|_| size >= 8)?;
            return Some(Entry { key: word, public, content: Content::Value(value) });
        }
        if size < 16 || body % 4 != 0 {
            return None;
        }
        let (parent, count) = (le::u32(self.data, at + 8)?, le::u32(self.data, at + 12)? as usize);
        let end = body.checked_add(count.checked_mul(12)?).filter(|end| *end <= self.data.len())?;
        let pairs = self.table.slice(self.at + body..self.at + end);
        Some(Entry { key: word, public, content: Content::Bag(RawBag { parent, pairs }) })
    }

    pub fn get(&self, entry: u16) -> Option<Entry> {
        self.entry(self.offset(entry)?)
    }

    /// The numbers of all entries of this configuration, with their positions.
    fn places(self) -> impl Iterator<Item = (u16, usize)> {
        (0..self.entry_count as usize).filter_map(move |n| {
            let (number, offset) = if self.flags & SPARSE != 0 {
                let at = self.offsets + n * 4;
                (le::u16(self.data, at)?, usize::from(le::u16(self.data, at + 2)?) * 4)
            } else {
                (n as u16, self.dense_offset(n)?)
            };
            Some((number, self.entries.checked_add(offset)?))
        })
    }

    /// The numbers of all entries of this configuration.
    pub fn numbers(self) -> impl Iterator<Item = u16> {
        self.places().map(|(number, _)| number)
    }

    fn key_at(&self, at: usize) -> Option<u32> {
        let flags = le::u16(self.data, at + 2)?;
        if flags & ENTRY_COMPACT != 0 {
            le::u16(self.data, at).map(u32::from)
        } else {
            le::u32(self.data, at + 4)
        }
    }

    /// The entry with a name. Those that `seen` marks have another one.
    fn find_named(&self, keys: &StringPool, name: &[u8], seen: &mut [bool]) -> Option<u16> {
        let found = self.places().find(|(number, at)| {
            let is_new = seen.get_mut(usize::from(*number)).is_none_or(|seen| !std::mem::replace(seen, true));
            is_new && self.key_at(*at).is_some_and(|key| keys.is(key, name))
        });
        found.map(|(number, _)| number)
    }
}
