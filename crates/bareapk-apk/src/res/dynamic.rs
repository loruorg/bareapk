//! Package numbers at run time. A shared library is compiled with number 0 and gets its real one when it is loaded.

use std::collections::HashMap;

use super::value::{Value, kind};

const FRAMEWORK: u8 = 0x01;
const APP: u8 = 0x7f;

/// How the code of one package group turns the numbers of the compiler into those of the running app.
#[derive(Clone, Debug)]
pub struct DynamicRefs {
    pub(super) assigned: u8,
    /// An app that is loaded as a library: its own number 0x7f means itself, not the main app.
    pub(super) app_as_library: bool,
    /// Names of libraries and the numbers that the compiler gave them.
    pub(super) entries: HashMap<String, u8>,
    lookup: [u8; 256],
    /// Resource IDs of an SDK in development and their final ones. Sorted.
    pub(super) aliases: Vec<(u32, u32)>,
}

impl DynamicRefs {
    pub(super) fn new(assigned: u8, app_as_library: bool) -> Self {
        let mut lookup = [0; 256];
        lookup[usize::from(APP)] = APP;
        lookup[usize::from(FRAMEWORK)] = FRAMEWORK;
        Self { assigned, app_as_library, entries: HashMap::new(), lookup, aliases: Vec::new() }
    }

    /// The number that resources of this package have now.
    pub fn assigned_package(&self) -> u8 {
        self.assigned
    }

    /// Tells that a library with this name has this number now.
    pub(super) fn map(&mut self, name: &str, assigned: u8) {
        if let Some(compiled) = self.entries.get(name) {
            self.lookup[usize::from(*compiled)] = assigned;
        }
    }

    /// The run-time ID for an ID from this package. `None` when it names a library that is not loaded.
    pub fn resolve_id(&self, id: u32) -> Option<u32> {
        if id & 0xffff_0000 == 0 {
            return Some(id);
        }
        let package = (id >> 24) as u8;
        let alias = self.aliases.binary_search_by_key(&id, |(staged, _)| *staged).ok();
        let target = alias.map_or(id, |n| self.aliases[n].1);
        if package == FRAMEWORK || (package == APP && !self.app_as_library) {
            return Some(target);
        }
        if package == 0 || package == APP {
            return Some(id & 0x00ff_ffff | u32::from(self.assigned) << 24);
        }
        match self.lookup[usize::from(package)] {
            0 => None,
            translated => Some(target & 0x00ff_ffff | u32::from(translated) << 24),
        }
    }

    /// The same for a value, if it is a reference or an attribute.
    pub fn resolve(&self, value: Value) -> Option<Value> {
        let plain = match value.kind {
            kind::DYNAMIC_REFERENCE => kind::REFERENCE,
            kind::DYNAMIC_ATTRIBUTE => kind::ATTRIBUTE,
            kind::REFERENCE | kind::ATTRIBUTE if self.app_as_library || value.data >> 24 == 0 => value.kind,
            _ => return Some(value),
        };
        Some(Value { kind: plain, data: self.resolve_id(value.data)? })
    }
}
