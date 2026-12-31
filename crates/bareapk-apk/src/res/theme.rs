//! Themes, and the attributes of a view: from its XML, its style, the default style and the theme, in this order.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::hash::IdHasher;
use super::manager::{AssetManager, Bag, BagEntry, Cookie, Selected, is_id};
use super::value::{EMPTY, Value, kind};
use super::walk::{Keyed, Walk};
use super::xml::Parser;

const MOST_ATTRIBUTES: usize = 20;

/// Values of attributes that styles gave. Sorted by attribute. Clones share them.
#[derive(Clone, Debug, Default)]
pub struct Theme {
    entries: Arc<[ThemeEntry]>,
    flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
struct ThemeEntry {
    key: u32,
    value: Value,
    cookie: Cookie,
    flags: u32,
}

impl Keyed for ThemeEntry {
    fn key(&self) -> u32 {
        self.key
    }
}

impl Keyed for BagEntry {
    fn key(&self) -> u32 {
        self.key
    }
}

/// The value of one attribute for `TypedArray`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Styled {
    pub selected: Selected,
    /// The layout or style that has the value, 0 for the theme.
    pub source: u32,
}

impl Styled {
    /// Whether `TypedArray.getIndex` names this attribute.
    pub fn is_set(&self) -> bool {
        !is_undefined(self.selected.value)
    }
}

fn is_undefined(value: Value) -> bool {
    value.is_null() && value.data != EMPTY
}

/// The values of a theme. An app has a theme for each context, and most of them are equal, so they share their values.
fn share(entries: Vec<ThemeEntry>) -> Arc<[ThemeEntry]> {
    static KNOWN: Mutex<Vec<(u64, Weak<[ThemeEntry]>)>> = Mutex::new(Vec::new());
    let mut hasher = IdHasher::default();
    entries.hash(&mut hasher);
    let hash = hasher.finish();
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    known.retain(|(_, e)| e.strong_count() > 0);
    let same = |(of, e): &(u64, Weak<[ThemeEntry]>)| {
        (*of == hash).then(|| e.upgrade()).flatten().filter(|e| **e == entries[..])
    };
    if let Some(shared) = known.iter().find_map(same) {
        return shared;
    }
    let new: Arc<[ThemeEntry]> = entries.into();
    known.push((hash, Arc::downgrade(&new)));
    new
}

impl Theme {
    pub fn new() -> Self {
        Self::default()
    }

    /// Changes of the configuration that can change this theme.
    pub fn flags(&self) -> u32 {
        self.flags
    }

    pub fn clear(&mut self) {
        self.entries = Arc::default();
    }

    /// Adds the attributes of a style. Without `force`, attributes that have a value keep it.
    pub fn apply(&mut self, assets: &mut AssetManager, style: u32, force: bool) -> Option<()> {
        let bag = assets.bag(style)?;
        self.flags |= bag.flags;
        // Both lists are sorted, so one walk over them is enough, however large the theme is.
        let mut out = Vec::with_capacity(self.entries.len() + bag.entries.len());
        let mut old = self.entries.iter().peekable();
        for entry in &bag.entries {
            if !is_id(entry.key) {
                // The resource is an array or an attribute.
                out.extend(old.copied());
                self.entries = share(out);
                return None;
            }
            while let Some(before) = old.next_if(|e| e.key < entry.key) {
                out.push(*before);
            }
            let known = old.next_if(|e| e.key == entry.key).copied();
            let new =
                ThemeEntry { key: entry.key, value: entry.value, cookie: entry.cookie, flags: bag.flags };
            match (known, is_undefined(entry.value)) {
                (Some(known), _) if !force => out.push(known),
                (_, false) => out.push(new),
                // `@null` removes a value, but only with force.
                (_, true) => {}
            }
        }
        out.extend(old.copied());
        self.entries = share(out);
        Some(())
    }

    /// Makes the theme again from styles, after the assets changed.
    pub fn rebase(&mut self, assets: &mut AssetManager, styles: &[(u32, bool)]) {
        self.clear();
        for (style, force) in styles {
            // A style that is gone gives nothing, as on a device.
            let _ = self.apply(assets, *style, *force);
        }
    }

    /// The value of an attribute. References to other attributes are followed, references to resources are not.
    pub fn get(&self, attribute: u32) -> Option<Selected> {
        self.follow(self.entry(attribute)?)
    }

    fn entry(&self, key: u32) -> Option<&ThemeEntry> {
        self.entries.binary_search_by_key(&key, |e| e.key).ok().map(|n| &self.entries[n])
    }

    /// The value of an entry, or of the attribute that it refers to.
    fn follow<'a>(&'a self, mut entry: &'a ThemeEntry) -> Option<Selected> {
        let mut flags = 0;
        for _ in 0..=MOST_ATTRIBUTES {
            flags |= entry.flags;
            if entry.value.kind != kind::ATTRIBUTE {
                return Some(Selected {
                    value: entry.value,
                    cookie: Some(entry.cookie),
                    flags,
                    ..Selected::default()
                });
            }
            entry = self.entry(entry.value.data)?;
        }
        None
    }

    /// Follows an attribute through the theme, then references through the assets.
    pub fn resolve(&self, assets: &mut AssetManager, selected: &mut Selected) -> Option<()> {
        if selected.value.kind != kind::ATTRIBUTE {
            return assets.resolve(selected);
        }
        let mut found = self.get(selected.value.data)?;
        assets.resolve(&mut found)?;
        found.flags |= selected.flags;
        *selected = found;
        Some(())
    }

    /// Attributes and values, for a dump.
    pub fn iter(&self) -> impl Iterator<Item = (u32, Value, Cookie)> + '_ {
        self.entries.iter().map(|e| (e.key, e.value, e.cookie))
    }

    /// Takes over the theme of another asset manager. Values from APKs that are not in this one are left out, and package
    /// numbers are changed to those of this one.
    pub fn copy_from(&mut self, assets: &AssetManager, source: &Self, source_assets: &AssetManager) {
        self.flags = source.flags;
        let mut entries = Vec::with_capacity(source.entries.len());
        let mut cookies: HashMap<Cookie, Cookie> = HashMap::new();
        let mut packages: HashMap<(Cookie, u8), u8> = HashMap::new();
        for (from, apk) in source_assets.apks().iter().enumerate() {
            let from = from as Cookie;
            let Some(to) = assets.apks().iter().position(|a| Arc::ptr_eq(a, apk)) else { continue };
            cookies.insert(from, to as Cookie);
            for n in 0..apk.table.packages.len() {
                if let (Some(old), Some(new)) =
                    (source_assets.assigned(from, n), assets.assigned(to as Cookie, n))
                {
                    packages.insert((from, old), new);
                }
            }
        }
        let renumber = |cookie: Cookie, id: u32| {
            let package = packages.get(&(cookie, (id >> 24) as u8))?;
            Some(id & 0x00ff_ffff | u32::from(*package) << 24)
        };
        for entry in &*source.entries {
            let mut new = *entry;
            let reference = matches!(
                entry.value.kind,
                kind::ATTRIBUTE | kind::REFERENCE | kind::DYNAMIC_ATTRIBUTE | kind::DYNAMIC_REFERENCE
            ) && entry.value.data != 0;
            if reference {
                let Some(data) = renumber(entry.cookie, entry.value.data) else { continue };
                new.value.data = data;
            }
            new.cookie = match cookies.get(&entry.cookie) {
                Some(cookie) => *cookie,
                None if reference || entry.value.kind == kind::STRING => continue,
                None => 0,
            };
            if entry.key >> 24 != 1 {
                let owner = source_assets.owner(entry.key);
                let Some(key) = owner.and_then(|owner| renumber(owner, entry.key)) else { continue };
                new.key = key;
            }
            entries.push(new);
        }
        entries.sort_by_key(|e: &ThemeEntry| e.key);
        self.entries = share(entries);
    }

    fn style_bag(&self, assets: &mut AssetManager, attribute: u32, fallback: u32) -> (Option<Arc<Bag>>, u32) {
        let mut flags = 0;
        if attribute != 0
            && let Some(value) = self.get(attribute)
        {
            flags = value.flags;
            if value.value.kind == kind::REFERENCE
                && let Some(bag) = assets.bag(value.value.data)
            {
                return (Some(bag), flags);
            }
        }
        (if fallback != 0 { assets.bag(fallback) } else { None }, flags)
    }

    fn xml_style_bag(&self, assets: &mut AssetManager, xml: &Parser) -> (Option<Arc<Bag>>, u32) {
        let style = xml.style_position().and_then(|n| xml.attribute(n));
        match style.map(|a| a.value) {
            Some(Value { kind: kind::ATTRIBUTE, data }) => match self.get(data) {
                Some(found) if found.value.kind == kind::REFERENCE => {
                    (assets.bag(found.value.data), found.flags)
                }
                _ => (None, 0),
            },
            Some(Value { kind: kind::REFERENCE, data }) => (assets.bag(data), 0),
            _ => (None, 0),
        }
    }

    /// The values of attributes for a view, one for each of `attributes`.
    pub fn style_attributes(
        &self,
        assets: &mut AssetManager,
        xml: Option<&Parser>,
        default_attribute: u32,
        default_style: u32,
        attributes: &[u32],
    ) -> Vec<Styled> {
        let (default_bag, mut default_flags) = self.style_bag(assets, default_attribute, default_style);
        let (xml_bag, xml_flags) = xml.map(|xml| self.xml_style_bag(assets, xml)).unwrap_or_default();
        // The platform adds the flags of the XML style to those of the default style.
        default_flags |= xml_flags;
        let ids: Vec<u32> = xml
            .map(|xml| (0..xml.attribute_count()).map(|n| xml.attribute_id(n)).collect())
            .unwrap_or_default();
        let mut bags = [walk(&xml_bag, 0), walk(&default_bag, default_flags)];
        let mut own = Walk::new(&self.entries);
        let one = |key: &u32| {
            let key = *key;
            let mut out = Styled::default();
            if let Some(xml) = xml
                && let Some(attribute) = ids.iter().position(|id| *id == key).and_then(|n| xml.attribute(n))
            {
                out = Styled {
                    selected: Selected { value: attribute.value, ..Selected::default() },
                    source: xml.source,
                };
            }
            for (bag, flags) in bags.iter_mut().flatten() {
                if is_undefined(out.selected.value)
                    && let Some(entry) = bag.find(key)
                {
                    let (value, cookie, flags) = (entry.value, Some(entry.cookie), *flags);
                    let selected = Selected { value, cookie, flags, ..Selected::default() };
                    out = Styled { selected, source: entry.style };
                }
            }
            self.finish(assets, &mut own, key, &mut out.selected);
            out
        };
        attributes.iter().map(one).collect()
    }

    /// The values of attributes from a default style, where `given` can name an attribute for some of them.
    pub fn resolve_attributes(
        &self,
        assets: &mut AssetManager,
        default_attribute: u32,
        default_style: u32,
        given: &[u32],
        attributes: &[u32],
    ) -> Vec<Styled> {
        let (bag, flags) = self.style_bag(assets, default_attribute, default_style);
        let mut own = Walk::new(&self.entries);
        let one = |(n, key): (usize, &u32)| {
            let mut selected = Selected::default();
            match given.get(n) {
                Some(attribute) if *attribute != 0 => {
                    selected.value = Value { kind: kind::ATTRIBUTE, data: *attribute };
                }
                _ => {
                    if let Some((bag, entry)) = bag.as_ref().and_then(|bag| Some((bag, bag.get(*key)?))) {
                        selected.value = entry.value;
                        (selected.cookie, selected.flags) = (Some(entry.cookie), bag.flags | flags);
                    }
                }
            }
            self.finish(assets, &mut own, *key, &mut selected);
            Styled { selected, source: 0 }
        };
        attributes.iter().enumerate().map(one).collect()
    }

    /// Resolves a value, or takes the one of the theme when there is none yet. `own` walks through the entries of the theme.
    fn finish(
        &self,
        assets: &mut AssetManager,
        own: &mut Walk<'_, ThemeEntry>,
        key: u32,
        selected: &mut Selected,
    ) {
        // A resource that does not exist leaves the last reference, which the caller sees.
        if !selected.value.is_null() {
            let _ = self.resolve(assets, selected);
        } else if selected.value.data != EMPTY
            && let Some(value) = own.find(key).and_then(|entry| self.follow(entry))
        {
            *selected = value;
            let _ = assets.resolve(selected);
        }
        null_reference(selected);
    }
}

/// A walk through a style, and the flags for what it finds.
fn walk(bag: &Option<Arc<Bag>>, flags: u32) -> Option<(Walk<'_, BagEntry>, u32)> {
    bag.as_deref().map(|bag| (Walk::new(&bag.entries), bag.flags | flags))
}

/// `@null` is written as a reference to 0.
fn null_reference(selected: &mut Selected) {
    if selected.value == Value::reference(0) {
        selected.value = Value::default();
        selected.cookie = None;
    }
}

/// The values of attributes from the XML alone, without a theme.
pub fn xml_attributes(assets: &mut AssetManager, xml: &Parser, attributes: &[u32]) -> Vec<Styled> {
    let one = |key: &u32| {
        let value = xml.find_attribute_id(*key).and_then(|n| xml.attribute(n)).map(|a| a.value);
        let mut selected = Selected { value: value.unwrap_or_default(), ..Selected::default() };
        if !selected.value.is_null() {
            let _ = assets.resolve(&mut selected);
        }
        null_reference(&mut selected);
        Styled { selected, source: 0 }
    };
    attributes.iter().map(one).collect()
}
