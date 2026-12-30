//! Methods by their signature, and which method of the interfaces a class gets when it has none of its own.

use super::{Class, Method};

const END: u32 = u32::MAX;

/// The numbers 0, 1, 2 and so on, in chains by hash. A class can have hundreds of methods and look for each of them.
pub(super) struct Chains {
    heads: Vec<u32>,
    next: Vec<u32>,
}

impl Chains {
    /// More entries than `count` make the chains longer, no more.
    pub fn with_room(count: usize) -> Self {
        Self { heads: vec![END; count.max(4).next_power_of_two()], next: Vec::with_capacity(count) }
    }

    fn head(&self, hash: u32) -> usize {
        hash as usize & (self.heads.len() - 1)
    }

    /// Gives the next number this hash.
    pub fn add(&mut self, hash: u32) {
        let head = self.head(hash);
        self.next.push(std::mem::replace(&mut self.heads[head], self.next.len() as u32));
    }

    /// The numbers that can have this hash, the newest first.
    pub fn with(&self, hash: u32) -> impl Iterator<Item = usize> {
        let mut at = self.heads[self.head(hash)];
        std::iter::from_fn(move || {
            let now = (at != END).then_some(at as usize)?;
            at = self.next[now];
            Some(now)
        })
    }
}

/// Methods that differ in their signature.
pub(super) struct Signatures {
    methods: Vec<&'static Method>,
    chains: Chains,
}

impl Signatures {
    pub fn with_room(count: usize) -> Self {
        Self { methods: Vec::new(), chains: Chains::with_room(count) }
    }

    /// Adds the method if none is like it.
    pub fn add(&mut self, m: &'static Method) {
        if !self.chains.with(m.hash).any(|i| self.methods[i].same_signature(m)) {
            self.methods.push(m);
            self.chains.add(m.hash);
        }
    }

    /// In the order in which they came.
    pub fn into_methods(self) -> Vec<&'static Method> {
        self.methods
    }
}

/// The methods of all interfaces of a class.
pub(super) struct Defaults {
    /// The last interface first, because chains give the newest entry first.
    methods: Vec<&'static Method>,
    chains: Chains,
}

impl Defaults {
    pub fn of(all: &[&'static Class]) -> Self {
        let methods: Vec<_> = all.iter().rev().flat_map(|i| i.virtual_methods().iter().rev()).collect();
        let mut chains = Chains::with_room(methods.len());
        methods.iter().for_each(|m| chains.add(m.hash));
        Self { methods, chains }
    }

    /// The method of the most specific interface, and whether several of them have code.
    pub fn best(&self, want: &'static Method) -> (&'static Method, bool) {
        let found = self.chains.with(want.hash).map(|i| self.methods[i]);
        let found: Vec<&'static Method> = found.filter(|m| m.same_signature(want)).collect();
        let is_best = |m: &&&'static Method| {
            !found.iter().any(|o| o.class() != m.class() && o.class().is_subclass_of(m.class()))
        };
        let best: Vec<&'static Method> = found.iter().filter(is_best).copied().collect();
        let with_code: Vec<&'static Method> = best.iter().filter(|m| !m.is_abstract()).copied().collect();
        match with_code[..] {
            [] => (best.first().copied().unwrap_or(want), false),
            [one] => (one, false),
            [first, ..] => (first, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_give_the_newest_first() {
        let mut chains = Chains::with_room(2);
        [5, 9, 5, 6, 13].into_iter().for_each(|h| chains.add(h));
        // 5, 9 and 13 share a chain, because there are four of them.
        assert_eq!(chains.with(5).collect::<Vec<_>>(), [4, 2, 1, 0]);
        assert_eq!(chains.with(6).collect::<Vec<_>>(), [3]);
        assert_eq!(chains.with(7).count(), 0);
    }
}
