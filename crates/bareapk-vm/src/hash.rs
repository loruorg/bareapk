//! A fast hash for names. The names come from files that the user chose to run, so collisions on purpose hurt nobody
//! else.

use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default, Clone, Copy)]
pub struct NameHasher(u64);

const FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;

impl Hasher for NameHasher {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.write_u64(u64::from_le_bytes(last) ^ (rest.len() as u64) << 56);
    }

    fn write_u32(&mut self, v: u32) {
        self.write_u64(v.into());
    }

    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }

    fn write_u8(&mut self, v: u8) {
        self.write_u64(v.into());
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(FACTOR).rotate_left(23);
    }
}

pub type Map<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<NameHasher>>;
pub type Set<K> = std::collections::HashSet<K, BuildHasherDefault<NameHasher>>;

/// Hashes text that arrives in pieces: `add(add(START, "ab"), "c") == add(START, "abc")`.
pub const fn add(mut hash: u32, bytes: &[u8]) -> u32 {
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u32).wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

pub const START: u32 = 0x811c_9dc5;

/// The hash of a method's name and descriptor.
pub fn method(name: &[u8], descriptor: u32) -> u32 {
    add(START, name).rotate_left(7) ^ descriptor
}
