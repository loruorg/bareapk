//! What each point of a function knows about memory: a version for each region. Two loads of one place see the same value if
//! the region has the same version at both.

use std::collections::HashMap;

use bareapk_vm::compiled::{helper, layout};
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{Block, Function, Inst, InstructionData, MemFlagsData, Opcode, Value, ValueDef};

use crate::translate::region;

/// The number of the instruction that changed a region last, or of the block where ways with different ones meet.
pub type Version = u32;

/// Blocks have numbers above those of instructions.
const BLOCK: u32 = 1 << 31;

/// Versions at one point.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Versions {
    /// For the Java heap as a whole, for all regions that the list does not have.
    heap: Version,
    /// The same for the regions of the runtime.
    own: Version,
    /// Regions that were written on their own since then, in order.
    regions: Vec<(u32, Version)>,
}

/// What an instruction does to memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    None,
    Store(u32),
    /// Changes what belongs to the runtime, such as the free memory of the thread, and no field, element or static field.
    Own,
    All,
}

/// Fields, elements and static fields. All other regions belong to the runtime.
fn is_heap(region: u32) -> bool {
    region >= region::ELEMENTS
}

pub fn flags_of(f: &Function, i: Inst) -> Option<MemFlagsData> {
    f.dfg.insts[i].memflags_data(&f.dfg)
}

/// The region of an access, or None if it has no name.
pub fn region_of(f: &Function, flags: MemFlagsData) -> Option<u32> {
    Some(f.dfg.alias_regions[flags.alias_region()?].user_id)
}

/// The function of the runtime that an address leads to, by its place in the table.
fn helper_at(f: &Function, address: Value) -> Option<usize> {
    let load = |v: Value| {
        let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else { return None };
        let InstructionData::Load { opcode: Opcode::Load, arg, offset, .. } = f.dfg.insts[i] else { return None };
        Some((arg, i32::from(offset)))
    };
    let (table, place) = load(address)?;
    let (env, at) = load(table)?;
    let is_env = matches!(f.dfg.value_def(f.dfg.resolve_aliases(env)), ValueDef::Param(_, 0));
    (is_env && at == layout::ENV_HELPERS).then_some(place as usize / 8)
}

/// Functions of the runtime that change no field, element or static field that the code could have read before. Objects that
/// they make are new.
fn is_harmless(number: usize) -> bool {
    [
        helper::STOP,
        helper::COUNTED,
        helper::START,
        helper::NEW_OBJECT,
        helper::NEW_ARRAY,
        helper::STRING,
        helper::CAST,
        helper::CHECK_ELEMENT,
        helper::IS_INSTANCE,
        helper::FIND_INTERFACE,
        helper::LEARN_VARIABLE,
        helper::REMAINDER_F,
        helper::REMAINDER_D,
    ]
    .iter()
    .any(|h| h.number == number)
}

pub fn effect(f: &Function, i: Inst) -> Effect {
    let data = &f.dfg.insts[i];
    let opcode = data.opcode();
    if opcode.is_call() {
        let address = match data {
            InstructionData::CallIndirect { .. } | InstructionData::TryCallIndirect { .. } => {
                f.dfg.inst_args(i).first().copied()
            }
            _ => None,
        };
        let number = address.and_then(|a| helper_at(f, a));
        return if number.is_some_and(is_harmless) { Effect::Own } else { Effect::All };
    }
    if matches!(opcode, Opcode::AtomicLoad | Opcode::AtomicRmw | Opcode::AtomicCas | Opcode::Fence) {
        // Reads of volatile fields. What other threads wrote before is visible afterwards.
        return Effect::All;
    }
    if !opcode.can_store() {
        return Effect::None;
    }
    let Some(flags) = flags_of(f, i) else { return Effect::All };
    match region_of(f, flags) {
        // A store of a reference in processor order is a plain store for this thread.
        Some(r) if opcode != Opcode::AtomicStore || !flags.volatile() => Effect::Store(r),
        _ => Effect::All,
    }
}

impl Versions {
    pub fn of(&self, region: u32) -> Version {
        match self.regions.binary_search_by_key(&region, |r| r.0) {
            Ok(n) => self.regions[n].1,
            Err(_) if is_heap(region) => self.heap,
            Err(_) => self.own,
        }
    }

    pub fn apply(&mut self, effect: Effect, i: Inst) {
        let now = i.as_u32() + 1;
        match effect {
            Effect::None => {}
            Effect::Store(r) => match self.regions.binary_search_by_key(&r, |r| r.0) {
                Ok(n) => self.regions[n].1 = now,
                Err(n) => self.regions.insert(n, (r, now)),
            },
            Effect::Own => {
                self.own = now;
                self.regions.retain(|(r, _)| is_heap(*r));
            }
            Effect::All => *self = Versions { heap: now, own: now, regions: Vec::new() },
        }
    }

    /// The versions where two ways meet at a block.
    fn meet(&mut self, other: &Versions, at: Block) {
        let here = at.as_u32() | BLOCK;
        let mut all: Vec<u32> = self.regions.iter().chain(&other.regions).map(|r| r.0).collect();
        all.sort_unstable();
        all.dedup();
        let one = |a: Version, b: Version| if a == b { a } else { here };
        let regions = all.into_iter().map(|r| (r, one(self.of(r), other.of(r)))).collect();
        *self = Versions { heap: one(self.heap, other.heap), own: one(self.own, other.own), regions };
        let (heap, own) = (self.heap, self.own);
        // A region with the version of all others needs no entry, so that equal states look equal.
        self.regions.retain(|(r, v)| *v != if is_heap(*r) { heap } else { own });
    }
}

/// The versions at the start of each block.
pub fn at_starts(f: &Function, cfg: &ControlFlowGraph, tree: &DominatorTree) -> HashMap<Block, Versions> {
    let order: Vec<Block> = tree.cfg_rpo().copied().collect();
    let mut effects: HashMap<Block, Vec<(Inst, Effect)>> = HashMap::with_capacity(order.len());
    for b in &order {
        let all = f.layout.block_insts(*b).map(|i| (i, effect(f, i))).filter(|(_, e)| *e != Effect::None);
        effects.insert(*b, all.collect());
    }
    let mut starts: HashMap<Block, Versions> = HashMap::with_capacity(order.len());
    let mut ends: HashMap<Block, Versions> = HashMap::with_capacity(order.len());
    let mut changed = true;
    while changed {
        changed = false;
        for b in &order {
            // Ways that nobody has looked at yet do not count. When they do, the block is looked at again.
            let mut known = cfg.pred_iter(*b).filter_map(|p| ends.get(&p.block));
            let mut start = known.next().cloned().unwrap_or_default();
            known.for_each(|v| start.meet(v, *b));
            if starts.get(b) == Some(&start) {
                continue;
            }
            // Versions of a block only replace others, so this ends.
            let mut end = start.clone();
            effects[b].iter().for_each(|(i, e)| end.apply(*e, *i));
            starts.insert(*b, start);
            changed |= ends.insert(*b, end.clone()).as_ref() != Some(&end);
        }
    }
    starts
}
