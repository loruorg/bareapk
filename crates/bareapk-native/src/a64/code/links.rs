//! The jumps that lead from region to region.

use super::Addresses;

/// Places of jumps by the guest address to which they go, connected or not. An app has some hundred thousand of them, so the
/// jumps to one address are a chain and not a list of their own.
#[derive(Default)]
pub struct Links {
    /// The number of the last jump to an address, counted from 1.
    last: Addresses<u32>,
    /// The place of each jump in two halves, and the number of the one before it with the same address, or zero.
    all: Vec<[u32; 3]>,
}

impl Links {
    pub fn add(&mut self, to: u64, site: u64) {
        let number = self.all.len() as u32 + 1;
        let before = self.last.insert(to, number).unwrap_or(0);
        self.all.push([site as u32, (site >> 32) as u32, before]);
    }

    /// The places of all jumps to an address.
    pub fn to(&self, pc: u64) -> impl Iterator<Item = u64> + '_ {
        let mut next = self.last.get(&pc).copied().unwrap_or(0);
        std::iter::from_fn(move || {
            let [low, high, before] = *self.all.get((next as usize).checked_sub(1)?)?;
            next = before;
            Some(low as u64 | (high as u64) << 32)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jumps_are_found_by_their_target() {
        let mut links = Links::default();
        for (to, site) in [(7, 0x7f00_0000_0010), (8, 0x7f00_0000_0020), (7, 0x7f00_0000_0030)] {
            links.add(to, site);
        }
        assert_eq!(links.to(7).collect::<Vec<_>>(), [0x7f00_0000_0030, 0x7f00_0000_0010]);
        assert_eq!(links.to(8).collect::<Vec<_>>(), [0x7f00_0000_0020]);
        assert_eq!(links.to(9).count(), 0);
    }
}
