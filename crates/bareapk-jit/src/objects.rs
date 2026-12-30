//! Objects that the code itself makes: their class is certain, and those that never leave the code need no memory.
//!
//! The planner walks through a method and all methods that become a part of it, and follows each new object through the
//! registers. A call on such an object always reaches the same method. If nothing but accesses of fields happens to an
//! object, its fields become variables. Any other use lets it escape, and then it is an object like all others.

use std::collections::BTreeMap;

use bareapk_vm::Class;

use crate::facts::Facts;
use crate::flow::Flow;

/// What is known about the object in a register, which is not null.
#[derive(Clone, Copy)]
pub struct Known {
    pub class: &'static Class,
    /// The instruction that made it, as an index into the list of all [`Site`]s, if it can stay in variables.
    pub site: Option<usize>,
}

impl PartialEq for Known {
    fn eq(&self, other: &Known) -> bool {
        self.class.number() == other.class.number() && self.site == other.site
    }
}

/// An instruction that makes an object.
#[derive(Default)]
pub struct Site {
    /// The letters of the fields that the code uses, by their offsets.
    pub fields: BTreeMap<u32, u8>,
    pub escapes: bool,
}

/// What an instruction does with a known object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Use {
    /// It makes the object of a site, uses a field of it, or locks it.
    Site(usize),
    /// It looks at the class, and this is the answer.
    Is(bool),
}

/// The known object in each register.
type State = Vec<Option<Known>>;

/// The walk through one method.
pub struct Walk {
    /// What all looked at ways to a block agree on. None before the first one.
    at: Vec<Option<State>>,
    is_done: Vec<bool>,
    /// The blocks that lead to each block.
    before: Vec<Vec<usize>>,
    registers: usize,
}

impl Walk {
    pub fn new(flow: &Flow, start: State) -> Walk {
        let mut before = vec![Vec::new(); flow.blocks.len()];
        for b in 0..flow.blocks.len() {
            flow.followers(b).into_iter().for_each(|to| before[to].push(b));
        }
        let (mut at, registers) = (vec![None; flow.blocks.len()], start.len());
        at[flow.entry] = Some(start);
        Walk { at, is_done: vec![false; flow.blocks.len()], before, registers }
    }

    /// The registers at the start of a block. Blocks come in the order of [`Flow::order`].
    pub fn enter(&mut self, b: usize, flow: &Flow, facts: &Facts, sites: &mut [Site]) -> State {
        self.is_done[b] = true;
        let mut state = self.at[b].take().unwrap_or_else(|| vec![None; self.registers]);
        // Nobody knows yet what registers have at the end of a loop, except those that it never writes.
        let mut work: Vec<usize> = self.before[b].iter().copied().filter(|p| !self.is_done[*p] || *p == b).collect();
        if !work.is_empty() {
            let mut inside = vec![false; self.at.len()];
            inside[b] = true;
            let mut all = vec![b];
            while let Some(p) = work.pop() {
                if !std::mem::replace(&mut inside[p], true) {
                    all.push(p);
                    work.extend(&self.before[p]);
                }
            }
            for r in all.into_iter().flat_map(|p| flow.blocks[p].insns.clone()).flat_map(|n| facts.written(n)) {
                if let Some(known) = state.get_mut(usize::from(r)).and_then(Option::take)
                    && facts.is_live(b, r)
                {
                    escape(sites, Some(known));
                }
            }
        }
        self.at[b] = Some(state.clone());
        state
    }

    /// The code goes from a point with a state to a block. An object that not all ways have in the same register is one like
    /// all others, if somebody reads the register.
    pub fn go(&mut self, to: usize, state: &State, facts: &Facts, sites: &mut [Site]) {
        let Some(there) = &mut self.at[to] else {
            self.at[to] = Some(state.clone());
            return;
        };
        for (r, (there, here)) in there.iter_mut().zip(state).enumerate() {
            if there == here {
                continue;
            }
            if facts.is_live(to, r as u16) {
                escape(sites, *there);
                escape(sites, *here);
            }
            if self.is_done[to] {
                // The code of the block builds on what it has, and that holds for all rounds.
                debug_assert!(there.is_none() || !facts.is_live(to, r as u16));
                continue;
            }
            // Two objects of one class still have one class.
            let class = there.zip(*here).filter(|(a, b)| a.class.number() == b.class.number());
            *there = class.map(|(a, _)| Known { class: a.class, site: None });
        }
    }
}

/// Something happens to an object that needs memory for it.
pub fn escape(sites: &mut [Site], known: Option<Known>) {
    if let Some(n) = known.and_then(|k| k.site) {
        sites[n].escapes = true;
    }
}
