//! Values of a camera: what it can do, what an app wants of a picture, and how a picture was made. Java code reads and writes them
//! as bytes, machine code as arrays.

use std::collections::BTreeMap;

use super::tags::TAGS;

/// The types of values, with the numbers that Java and the NDK have for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Byte = 0,
    Int = 1,
    Float = 2,
    Long = 3,
    Double = 4,
    /// Two numbers, one above the other.
    Rational = 5,
}

impl Kind {
    /// Bytes of one value.
    pub fn size(self) -> usize {
        match self {
            Self::Byte => 1,
            Self::Int | Self::Float => 4,
            Self::Long | Self::Double | Self::Rational => 8,
        }
    }
}

/// All names begin like this.
const PREFIX: &str = "android.";

/// The number of a value with a name such as `android.lens.facing`.
pub(crate) fn tag(name: &str) -> Option<u32> {
    let name = name.strip_prefix(PREFIX)?;
    TAGS.binary_search_by_key(&name, |(own, ..)| own).ok().map(|at| TAGS[at].1)
}

pub(crate) fn kind_of(tag: u32) -> Option<Kind> {
    TAGS.iter().find(|(_, own, _)| *own == tag).map(|(.., kind)| *kind)
}

/// Values by their numbers, each as the bytes of its array.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Data(BTreeMap<u32, Vec<u8>>);

/// Numbers that a camera value can have.
pub(crate) trait Number: bytemuck::NoUninit + bytemuck::AnyBitPattern {
    const KINDS: &'static [Kind];
}

impl Number for u8 {
    const KINDS: &'static [Kind] = &[Kind::Byte];
}

impl Number for i32 {
    const KINDS: &'static [Kind] = &[Kind::Int, Kind::Rational];
}

impl Number for f32 {
    const KINDS: &'static [Kind] = &[Kind::Float];
}

impl Number for f64 {
    const KINDS: &'static [Kind] = &[Kind::Double];
}

impl Number for i64 {
    const KINDS: &'static [Kind] = &[Kind::Long];
}

impl Data {
    /// Sets a value by its name without `android.`. Names and types come from this program, so a wrong one is a fault of it, which the
    /// tests find.
    pub fn set<T: Number>(&mut self, name: &str, values: &[T]) -> &mut Self {
        let known = TAGS.binary_search_by_key(&name, |(own, ..)| own).map(|at| TAGS[at]);
        debug_assert!(known.is_ok_and(|(.., kind)| T::KINDS.contains(&kind)), "{name}");
        if let Ok((_, tag, _)) = known {
            self.0.insert(tag, bytemuck::cast_slice(values).to_vec());
        }
        self
    }

    /// The first number of a value.
    pub fn get<T: Number>(&self, name: &str) -> Option<T> {
        self.all(name).first().copied()
    }

    /// All numbers of a value. Empty when it is not there.
    pub fn all<T: Number>(&self, name: &str) -> Vec<T> {
        let Ok(at) = TAGS.binary_search_by_key(&name, |(own, ..)| own) else { return Vec::new() };
        self.bytes(TAGS[at].1)
            .unwrap_or_default()
            .chunks_exact(size_of::<T>())
            .map(bytemuck::pod_read_unaligned)
            .collect()
    }

    pub fn bytes(&self, tag: u32) -> Option<&[u8]> {
        self.0.get(&tag).map(Vec::as_slice)
    }

    /// Sets the bytes of a value, or removes it.
    pub fn put(&mut self, tag: u32, bytes: Option<Vec<u8>>) {
        match bytes {
            Some(bytes) => self.0.insert(tag, bytes),
            None => self.0.remove(&tag),
        };
    }

    /// Takes all values of another one over its own.
    pub fn update(&mut self, other: &Self) {
        self.0.extend(other.0.iter().map(|(tag, bytes)| (*tag, bytes.clone())));
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Bytes in memory.
    pub fn size(&self) -> usize {
        self.0.values().map(|bytes| bytes.len() + 16).sum()
    }

    /// The numbers of the values that are there.
    pub fn tags(&self) -> Vec<u32> {
        self.0.keys().copied().collect()
    }

    /// All of it as one list of bytes, for a parcel.
    pub fn pack(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size());
        for (tag, bytes) in &self.0 {
            out.extend(tag.to_le_bytes());
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend(bytes);
        }
        out
    }

    /// None when the bytes are not from [`Self::pack`].
    pub fn unpack(mut bytes: &[u8]) -> Option<Self> {
        let mut out = Self::default();
        while !bytes.is_empty() {
            let (tag, rest) = bytes.split_first_chunk()?;
            let (length, rest) = rest.split_first_chunk()?;
            let (own, rest) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
            out.0.insert(u32::from_le_bytes(*tag), own.to_vec());
            bytes = rest;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_an_order_and_each_number_once() {
        assert!(TAGS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let mut numbers: Vec<u32> = TAGS.iter().map(|(_, tag, _)| *tag).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), TAGS.len());
        // Numbers of the NDK.
        assert_eq!(
            (tag("android.lens.facing"), tag("android.sensor.orientation")),
            (Some(0x8_0005), Some(0xe_000e))
        );
        assert_eq!((tag("lens.facing"), tag("android.nothing")), (None, None));
        assert_eq!(tag("android.lens.facing").and_then(kind_of), Some(Kind::Byte));
    }

    #[test]
    fn values_survive_a_parcel() {
        let mut data = Data::default();
        data.set("lens.facing", &[1u8])
            .set("sensor.orientation", &[90])
            .set("lens.info.availableApertures", &[1.7f32, 2.2]);
        assert_eq!(
            (data.get::<i32>("sensor.orientation"), data.all::<f32>("lens.info.availableApertures")),
            (Some(90), vec![1.7, 2.2])
        );
        assert_eq!(Data::unpack(&data.pack()), Some(data.clone()));
        assert_eq!(Data::unpack(&data.pack()[1..]), None);
        let mut other = Data::default();
        other.set("sensor.orientation", &[270]);
        data.update(&other);
        assert_eq!((data.len(), data.get::<i32>("sensor.orientation")), (3, Some(270)));
        data.put(tag("android.lens.facing").unwrap(), None);
        assert_eq!((data.get::<u8>("lens.facing"), data.len()), (None, 2));
    }
}
