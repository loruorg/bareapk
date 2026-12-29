//! The asset manager: finds the value of a resource for the present configuration in a list of APKs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::apk_assets::{ApkAssets, Asset, AssetKind, Shared};
use super::config::{Config, change};
use super::dynamic::DynamicRefs;
use super::pool::StringPool;
use super::table::{Content, Package, RawBag, Variant};
use super::value::{Value, kind};
use crate::{Error, Result};

const NO_GROUP: u8 = 0xff;
const MOST_REFERENCES: usize = 20;

/// Position of an APK in the list of an asset manager. Java counts from 1.
pub type Cookie = u32;

#[derive(Debug, Default)]
pub struct AssetManager {
    apks: Vec<Shared>,
    config: Config,
    groups: Vec<Group>,
    /// Group for each package number.
    by_package: Vec<u8>,
    bags: HashMap<u32, Arc<Bag>>,
    /// The style and its parents that a bag was made from.
    parents: HashMap<u32, Arc<[u32]>>,
    resolved: HashMap<u32, Selected>,
}

/// All packages with one number: an app and its split APKs.
#[derive(Debug)]
struct Group {
    refs: Arc<DynamicRefs>,
    members: Vec<Member>,
}

#[derive(Debug)]
struct Member {
    cookie: Cookie,
    /// Position in the table of the APK.
    package: usize,
    /// For each type, the variants that match the present configuration.
    fitting: Vec<Vec<u16>>,
}

/// A value, and where it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Selected {
    pub value: Value,
    /// `None` for values that no APK has, such as `@null`.
    pub cookie: Option<Cookie>,
    /// Changes of the configuration that can change the value, as bits of [`change`].
    pub flags: u32,
    /// The last resource on the way to the value.
    pub id: u32,
    pub config: Config,
}

/// A style, array, attribute or plural with everything that it inherits. Sorted by key.
#[derive(Clone, Debug, Default)]
pub struct Bag {
    pub flags: u32,
    pub entries: Vec<BagEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BagEntry {
    /// The ID of an attribute, or the position in an array.
    pub key: u32,
    pub value: Value,
    pub cookie: Cookie,
    /// The style that has this value.
    pub style: u32,
}

impl Bag {
    pub fn get(&self, key: u32) -> Option<&BagEntry> {
        self.entries.binary_search_by_key(&key, |e| e.key).ok().map(|n| &self.entries[n])
    }
}

/// The parts of a name such as `com.example:layout/main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceName {
    pub package: String,
    pub kind: String,
    pub entry: String,
}

impl std::fmt::Display for ResourceName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}/{}", self.package, self.kind, self.entry)
    }
}

struct Found {
    cookie: Cookie,
    group: usize,
    member: usize,
    content: Content,
    key: u32,
    config: Config,
    flags: u32,
}

/// An ID needs a package and a type. Entry 0 exists.
pub(super) fn is_id(id: u32) -> bool {
    id & 0x00ff_0000 != 0 && id & 0xff00_0000 != 0
}

/// Keys of arrays and attributes that are no resources, such as `ATTR_TYPE`.
fn is_internal(id: u32) -> bool {
    id & 0xffff_0000 != 0 && id & 0x00ff_0000 == 0
}

impl AssetManager {
    pub fn new() -> Self {
        Self { by_package: vec![NO_GROUP; 256], ..Self::default() }
    }

    pub fn apks(&self) -> &[Arc<ApkAssets>] {
        &self.apks
    }

    /// Replaces the list of APKs. Later ones win when values are equally good.
    pub fn set_apks(&mut self, apks: Vec<Arc<ApkAssets>>) {
        self.apks = apks;
        self.assign_packages();
        self.filter();
        self.forget(u32::MAX);
    }

    fn assign_packages(&mut self) {
        self.groups.clear();
        self.by_package = vec![NO_GROUP; 256];
        let mut refs: Vec<DynamicRefs> = Vec::new();
        // 1 is the framework.
        let mut next = 2;
        for (cookie, apk) in self.apks.iter().enumerate() {
            for (n, package) in apk.table.packages.iter().enumerate() {
                let assigned = if package.dynamic {
                    next += 1;
                    next - 1
                } else {
                    package.id
                };
                let slot = &mut self.by_package[usize::from(assigned)];
                if *slot == NO_GROUP {
                    *slot = self.groups.len() as u8;
                    refs.push(DynamicRefs::new(assigned, package.dynamic && package.id == 0x7f));
                    self.groups.push(Group { refs: Arc::new(refs[0].clone()), members: Vec::new() });
                }
                let group = usize::from(*slot);
                let member = Member { cookie: cookie as Cookie, package: n, fitting: Vec::new() };
                self.groups[group].members.push(member);
                refs[group].entries.extend(package.libraries.iter().cloned());
            }
        }
        // Now every library has its number.
        let mut aliases = Vec::new();
        for (n, group) in self.groups.iter().enumerate() {
            let package = package_of(&self.apks, &group.members[0]);
            let assigned = refs[n].assigned;
            refs.iter_mut().for_each(|r| r.map(&package.name, assigned));
            aliases.extend(group.members.iter().flat_map(|m| &package_of(&self.apks, m).aliases));
        }
        aliases.sort_unstable();
        for (group, mut refs) in self.groups.iter_mut().zip(refs) {
            refs.aliases.clone_from(&aliases);
            group.refs = Arc::new(refs);
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn set_config(&mut self, config: Config) {
        let changed = self.config.diff(&config);
        self.config = config;
        if changed != 0 {
            self.filter();
            self.forget(changed);
        }
    }

    fn filter(&mut self) {
        for member in self.groups.iter_mut().flat_map(|g| &mut g.members) {
            member.fitting.clear();
            for (number, spec) in package_of(&self.apks, member).specs() {
                member.fitting.resize_with(usize::from(number), Vec::new);
                let fitting =
                    spec.variants.iter().enumerate().filter(|(_, v)| v.config.matches(&self.config));
                member.fitting[usize::from(number) - 1] = fitting.map(|(n, _)| n as u16).collect();
            }
        }
    }

    fn forget(&mut self, changed: u32) {
        self.parents.clear();
        self.resolved.clear();
        self.bags.retain(|_, bag| changed != u32::MAX && bag.flags & changed == 0);
    }

    fn find_entry(&self, id: u32, density: u16, any_config: bool) -> Option<Found> {
        if !is_id(id) {
            return None;
        }
        let (type_index, entry) = ((id >> 16) as u8 - 1, id as u16);
        let group = usize::from(self.by_package[(id >> 24) as usize]);
        let members = &self.groups.get(group)?.members;
        let mut wanted = self.config;
        let other_density = density != 0 && density != self.config.density;
        if other_density {
            wanted.density = density;
        }

        let mut best: Option<(usize, &Variant, usize)> = None;
        let mut flags = 0;
        for (n, member) in members.iter().enumerate() {
            let package = package_of(&self.apks, member);
            let Some(spec) = package.spec(type_index) else { continue };
            flags |= spec.flags(entry);
            let mut consider = |variant| {
                let variant: &Variant = variant;
                if let Some((_, old, _)) = best {
                    let equal = || package.usage.loader && variant.config == old.config;
                    if any_config || !(variant.config.is_better_than(&old.config, &wanted) || equal()) {
                        return;
                    }
                }
                if let Some(at) = variant.offset(entry) {
                    best = Some((n, variant, at));
                }
            };
            if any_config {
                spec.variants.iter().for_each(&mut consider);
            } else if other_density {
                spec.variants.iter().filter(|v| v.config.matches(&wanted)).for_each(&mut consider);
            } else if let Some(fitting) = member.fitting.get(usize::from(type_index)) {
                fitting.iter().filter_map(|v| spec.variants.get(usize::from(*v))).for_each(&mut consider);
            }
        }
        let (member, variant, at) = best?;
        let entry = variant.entry(at)?;
        let cookie = members[member].cookie;
        Some(Found {
            cookie,
            group,
            member,
            content: entry.content,
            key: entry.key,
            config: variant.config,
            flags,
        })
    }

    /// The value of a resource. For a bag it is a reference to the resource itself, if `bags` allows that.
    pub fn value(&self, id: u32, bags: bool, density: u16) -> Option<Selected> {
        let found = self.find_entry(id, density, false)?;
        let value = match found.content {
            Content::Bag(_) if bags => Value::reference(id),
            Content::Bag(_) => return None,
            // A reference into a library that is not loaded stays as it is.
            Content::Value(value) => self.groups[found.group].refs.resolve(value).unwrap_or(value),
        };
        Some(Selected { value, cookie: Some(found.cookie), flags: found.flags, id, config: found.config })
    }

    /// Follows references until a value is something else. `None` when a resource on the way does not exist; then
    /// `selected` has the last one that does.
    pub fn resolve(&mut self, selected: &mut Selected) -> Option<()> {
        if selected.value.kind != kind::REFERENCE || selected.value.data == 0 {
            return Some(());
        }
        let (flags, first) = (selected.flags, selected.value.data);
        if let Some(known) = self.resolved.get(&first) {
            *selected = *known;
            selected.flags |= flags;
            return Some(());
        }
        let (mut on_the_way, mut id) = (0, first);
        for step in 0.. {
            let Some(next) = self.value(id, true, 0) else {
                selected.id = id;
                return None;
            };
            *selected = next;
            selected.flags |= on_the_way;
            let value = next.value;
            if value.kind != kind::REFERENCE || value.data == 0 || value.data == id || step == MOST_REFERENCES
            {
                break;
            }
            (on_the_way, id) = (selected.flags, value.data);
        }
        self.resolved.insert(first, *selected);
        selected.flags |= flags;
        Some(())
    }

    /// A style, array, attribute or plural, together with its parents.
    pub fn bag(&mut self, id: u32) -> Option<Arc<Bag>> {
        let mut seen = Vec::new();
        let bag = self.bag_below(id, &mut seen)?;
        self.parents.entry(id).or_insert_with(|| seen.into());
        Some(bag)
    }

    fn bag_below(&mut self, id: u32, seen: &mut Vec<u32>) -> Option<Arc<Bag>> {
        if let Some(bag) = self.bags.get(&id) {
            // The list of parents must be complete although the bag is known.
            if let Some(parents) = self.parents.get(&id) {
                seen.extend(parents.iter());
            } else {
                self.collect_parents(id, seen);
            }
            return Some(bag.clone());
        }
        let found = self.find_entry(id, 0, false)?;
        let Content::Bag(raw) = found.content else { return None };
        seen.push(id);
        let refs = self.groups[found.group].refs.clone();
        let mut bag = own_entries(&raw, &refs, found.cookie, id)?;
        bag.flags = found.flags;
        // A style that is its own ancestor counts as one without a parent.
        let parent = refs.resolve_id(raw.parent).unwrap_or(raw.parent);
        if raw.parent != 0 && !seen.contains(&parent) {
            let parent = self.bag_below(parent, seen)?;
            bag.flags |= parent.flags;
            bag.entries = merge(bag.entries, &parent.entries);
        }
        let bag = Arc::new(bag);
        self.bags.insert(id, bag.clone());
        Some(bag)
    }

    fn collect_parents(&self, id: u32, seen: &mut Vec<u32>) {
        let mut id = id;
        while !seen.contains(&id) {
            seen.push(id);
            match self.parent(id) {
                Some(parent) if parent != 0 => id = parent,
                _ => return,
            }
        }
    }

    /// The style that a style names as its parent, 0 for none.
    pub fn parent(&self, id: u32) -> Option<u32> {
        let found = self.find_entry(id, 0, false)?;
        let Content::Bag(raw) = found.content else { return None };
        self.groups[found.group].refs.resolve_id(raw.parent)
    }

    /// A style and all its parents, nearest first.
    pub fn style_chain(&mut self, id: u32) -> Arc<[u32]> {
        if self.bag(id).is_none() {
            return Arc::from([]);
        }
        self.parents.get(&id).cloned().unwrap_or_else(|| Arc::from([id]))
    }

    pub fn name(&self, id: u32) -> Option<ResourceName> {
        let found = self.find_entry(id, 0, true)?;
        let package = package_of(&self.apks, &self.groups[found.group].members[found.member]);
        Some(ResourceName {
            package: package.name.clone(),
            kind: package.type_name((id >> 16) as u8)?,
            entry: package.keys.get(found.key)?,
        })
    }

    /// In which parts of the configuration the values of a resource differ.
    pub fn flags(&self, id: u32) -> Option<u32> {
        self.find_entry(id, 0, true).map(|found| found.flags)
    }

    /// The ID for a name: `package:type/entry`, or less with the missing parts given separately.
    pub fn find(&self, name: &str, default_type: &str, default_package: &str) -> Option<u32> {
        let (package, rest) = name.split_once(':').unwrap_or(("", name));
        let package = package.strip_prefix('@').unwrap_or(package);
        let (type_name, entry) = rest.split_once('/').unwrap_or(("", rest));
        let or = |text, other| if str::is_empty(text) { other } else { text };
        let (package, type_name) = (or(package, default_package), or(type_name, default_type));
        if entry.is_empty() || (name.contains(':') && name.starts_with(':')) {
            return None;
        }
        for group in &self.groups {
            for member in &group.members {
                let candidate = package_of(&self.apks, member);
                if candidate.name != package {
                    break;
                }
                let private =
                    || if type_name == "attr" { candidate.find("^attr-private", entry) } else { None };
                if let Some(id) = candidate.find(type_name, entry).or_else(private) {
                    return Some(u32::from(group.refs.assigned) << 24 | id);
                }
            }
        }
        None
    }

    /// The texts of an APK. String values are indexes of it.
    pub fn pool(&self, cookie: Cookie) -> Option<&StringPool> {
        self.apks.get(cookie as usize).map(|apk| &apk.table.pool)
    }

    /// The text of a string value.
    pub fn text(&self, selected: &Selected) -> Option<String> {
        if selected.value.kind != kind::STRING {
            return None;
        }
        self.pool(selected.cookie?)?.get(selected.value.data)
    }

    /// Numbers and names of the packages.
    pub fn packages(&self) -> Vec<(u8, &str)> {
        let name = |g: &Group| package_of(&self.apks, &g.members[0]).name.as_str();
        self.groups.iter().map(|g| (g.refs.assigned, name(g))).collect()
    }

    /// The translation of package numbers for files of an APK.
    pub fn refs(&self, cookie: Cookie) -> Option<Arc<DynamicRefs>> {
        let group = self.groups.iter().find(|g| g.members.iter().any(|m| m.cookie == cookie))?;
        Some(group.refs.clone())
    }

    /// The number that a package of an APK has here.
    pub(super) fn assigned(&self, cookie: Cookie, package: usize) -> Option<u8> {
        let mut groups = self.groups.iter();
        let group = groups.find(|g| g.members.iter().any(|m| m.cookie == cookie && m.package == package))?;
        Some(group.refs.assigned)
    }

    /// Which APK gives the value of a resource for some configuration.
    pub(super) fn owner(&self, id: u32) -> Option<Cookie> {
        self.find_entry(id, 0, true).map(|found| found.cookie)
    }

    /// Configurations of all resources.
    pub fn configs(&self, without_system: bool, without_mipmaps: bool) -> BTreeSet<Config> {
        let mut out = BTreeSet::new();
        for package in self.all_packages(without_system) {
            for (number, config) in package.configs() {
                if !without_mipmaps || package.type_name(number).as_deref() != Some("mipmap") {
                    out.insert(*config);
                }
            }
        }
        out
    }

    /// Language tags of all resources.
    pub fn locales(&self, without_system: bool, canonical: bool) -> BTreeSet<String> {
        let packages = self.all_packages(without_system);
        let configs = packages.flat_map(Package::configs).map(|(_, config)| config);
        configs
            .filter(|c| c.diff(&Config::default()) & change::LOCALE != 0)
            .map(|c| c.locale_tag(canonical))
            .collect()
    }

    fn all_packages(&self, without_system: bool) -> impl Iterator<Item = &Package> {
        let members = self.groups.iter().flat_map(|g| &g.members);
        members.map(|m| package_of(&self.apks, m)).filter(move |p| !(without_system && p.usage.system))
    }

    /// Opens a file by its full name. The last APK that has it wins.
    pub fn open(&self, name: &str) -> Result<(Cookie, Asset)> {
        for (cookie, apk) in self.apks.iter().enumerate().rev() {
            match apk.open_file(name) {
                Ok(asset) => return Ok((cookie as Cookie, asset)),
                Err(error) if error.is_not_found() => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::not_found("asset", name))
    }

    pub fn open_in(&self, cookie: Cookie, name: &str) -> Result<Asset> {
        self.apks.get(cookie as usize).ok_or_else(|| Error::not_found("asset", name))?.open_file(name)
    }

    /// Names in a folder below `assets/`.
    pub fn list(&self, folder: &str) -> BTreeMap<String, AssetKind> {
        let folder = format!("assets/{folder}");
        let mut out = BTreeMap::new();
        for apk in self.apks.iter().rev() {
            for (name, kind) in apk.list(&folder) {
                out.entry(name).or_insert(kind);
            }
        }
        out
    }
}

fn package_of<'a>(apks: &'a [Shared], member: &Member) -> &'a Package {
    &apks[member.cookie as usize].table.packages[member.package]
}

fn own_entries(raw: &RawBag, refs: &DynamicRefs, cookie: Cookie, style: u32) -> Option<Bag> {
    let mut entries = Vec::with_capacity(raw.len());
    for (key, value) in raw.iter() {
        let key = if is_internal(key) { key } else { refs.resolve_id(key)? };
        entries.push(BagEntry { key, value: refs.resolve(value)?, cookie, style });
    }
    if !entries.is_sorted_by_key(|e| e.key) {
        entries.sort_by_key(|e| e.key);
    }
    Some(Bag { flags: 0, entries })
}

/// Joins two sorted lists. Where both have a key, the child wins.
fn merge(child: Vec<BagEntry>, parent: &[BagEntry]) -> Vec<BagEntry> {
    let mut out = Vec::with_capacity(child.len() + parent.len());
    let mut parent = parent.iter().peekable();
    for entry in child {
        while let Some(before) = parent.next_if(|p| p.key < entry.key) {
            out.push(*before);
        }
        parent.next_if(|p| p.key == entry.key);
        out.push(entry);
    }
    out.extend(parent);
    out
}
