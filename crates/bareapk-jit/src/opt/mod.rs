//! Work on Cranelift's instructions before Cranelift does its own.
//!
//! One walk over the tree of dominators removes values that exist already, loads of what is known, and branches whose way is
//! certain: checks for null and for the length of an array that an earlier check or the head of a loop has answered. Cranelift
//! does the first of these too, but it takes every call for one that changes all memory, and it keeps every branch.

mod memory;
pub mod proof;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::hash::Hash;

use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{Block, Function, Inst, InstructionData, Opcode, Type, Value};

use crate::translate::region;
use memory::{Effect, Version, Versions, effect, flags_of, region_of};
use proof::Facts;

/// A map that forgets what was added since a mark.
struct Scoped<K, V> {
    map: HashMap<K, V>,
    log: Vec<(K, Option<V>)>,
}

impl<K: Hash + Eq + Clone, V> Scoped<K, V> {
    fn new() -> Self {
        Scoped { map: HashMap::new(), log: Vec::new() }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    fn set(&mut self, key: K, value: V) {
        let old = self.map.insert(key.clone(), value);
        self.log.push((key, old));
    }

    fn mark(&self) -> usize {
        self.log.len()
    }

    fn forget(&mut self, mark: usize) {
        for (key, old) in self.log.drain(mark..).rev() {
            match old {
                Some(v) => self.map.insert(key, v),
                None => self.map.remove(&key),
            };
        }
    }
}

/// What a value is made of. Equal keys mean equal values.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Pure(Opcode, Type, [Value; 3], i64),
    /// An address, its offset, the region and its version.
    Load(Opcode, Type, Value, i64, u32, Version),
}

struct Walk<'a> {
    f: &'a mut Function,
    values: Scoped<Key, Value>,
    facts: Facts,
}

/// A step of the walk.
enum Step {
    Enter(Block),
    /// The marks of the maps when a block was entered.
    Leave(usize, proof::Mark),
}

/// Improves a function whose blocks are complete.
pub fn run(f: &mut Function) {
    let cfg = ControlFlowGraph::with_function(f);
    let tree = DominatorTree::with_function(f, &cfg);
    let mut starts = memory::at_starts(f, &cfg, &tree);
    let facts = Facts::new(f, &cfg, &tree);
    let mut walk = Walk { f, values: Scoped::new(), facts };
    let Some(entry) = walk.f.layout.entry_block() else { return };
    let mut steps = vec![Step::Enter(entry)];
    while let Some(step) = steps.pop() {
        match step {
            Step::Leave(values, facts) => {
                walk.values.forget(values);
                walk.facts.forget(facts);
            }
            Step::Enter(b) => {
                steps.push(Step::Leave(walk.values.mark(), walk.facts.mark()));
                steps.extend(tree.children(b).map(Step::Enter));
                walk.learn_from_way(b, &cfg);
                walk.block(b, starts.remove(&b).unwrap_or_default());
            }
        }
    }
}

impl Walk<'_> {
    fn resolve(&self, v: Value) -> Value {
        self.f.dfg.resolve_aliases(v)
    }

    /// If only one branch leads to a block, its condition is known there.
    fn learn_from_way(&mut self, b: Block, cfg: &ControlFlowGraph) {
        let mut ways = cfg.pred_iter(b);
        let (Some(way), None) = (ways.next(), ways.next()) else { return };
        if let InstructionData::Brif { arg, blocks, .. } = self.f.dfg.insts[way.inst] {
            let [yes, no] = blocks.map(|c| c.block(&self.f.dfg.value_lists));
            if yes != no {
                self.facts.learn(self.f, arg, yes == b);
            }
        }
    }

    fn block(&mut self, b: Block, mut versions: Versions) {
        let mut next = self.f.layout.first_inst(b);
        while let Some(i) = next {
            next = self.f.layout.next_inst(i);
            let effect = effect(self.f, i);
            if effect == Effect::None {
                self.instruction(i, &versions);
            } else {
                versions.apply(effect, i);
                self.remember_store(i, &versions);
            }
        }
    }

    /// The base of an address and its distance from there.
    fn place(&self, mut address: Value, mut offset: i64) -> (Value, i64) {
        loop {
            address = self.resolve(address);
            match proof::sum_with_constant(self.f, address) {
                Some((base, more)) => (address, offset) = (base, offset + more),
                None => return (address, offset),
            }
        }
    }

    fn instruction(&mut self, i: Inst, versions: &Versions) {
        let data = self.f.dfg.insts[i];
        let opcode = data.opcode();
        if let InstructionData::Brif { arg, blocks, .. } = data {
            if let Some(yes) = self.facts.decide(self.f, arg) {
                let destination = blocks[usize::from(!yes)];
                self.f.dfg.insts[i] = InstructionData::Jump { opcode: Opcode::Jump, destination };
            }
            return;
        }
        let results = self.f.dfg.inst_results(i);
        let [result] = *results else { return };
        let ty = self.f.dfg.value_type(result);
        let key = match data {
            InstructionData::Load { arg, offset, .. } => {
                let flags = flags_of(self.f, i);
                let known = flags.filter(|f| !f.volatile() && f.notrap());
                let Some((flags, region)) = known.and_then(|f| Some((f, region_of(self.f, f)?))) else { return };
                let version = if flags.readonly() { 0 } else { versions.of(region) };
                let (base, offset) = self.place(arg, i64::from(i32::from(offset)));
                Key::Load(opcode, ty, base, offset, region, version)
            }
            _ if opcode.can_load() || opcode.other_side_effects() || opcode.can_trap() => return,
            _ => match self.pure_key(i, opcode, ty) {
                Some(key) => key,
                None => return,
            },
        };
        if let Some(known) = self.values.get(&key).copied() {
            self.f.dfg.clear_results(i);
            self.f.dfg.change_to_alias(result, known);
            self.f.layout.remove_inst(i);
        } else {
            self.values.set(key, result);
        }
    }

    fn pure_key(&self, i: Inst, opcode: Opcode, ty: Type) -> Option<Key> {
        let none = Value::from_u32(u32::MAX - 1);
        let mut args = [none; 3];
        let mut extra = 0;
        match self.f.dfg.insts[i] {
            InstructionData::Unary { .. } | InstructionData::Binary { .. } | InstructionData::Ternary { .. } => {}
            InstructionData::IntCompare { cond, .. } => extra = cond as i64,
            InstructionData::FloatCompare { cond, .. } => extra = cond as i64,
            InstructionData::UnaryImm { imm, .. } => extra = imm.into(),
            InstructionData::UnaryIeee32 { imm, .. } => extra = imm.bits().into(),
            InstructionData::UnaryIeee64 { imm, .. } => extra = imm.bits() as i64,
            _ => return None,
        }
        for (to, from) in args.iter_mut().zip(self.f.dfg.inst_args(i)) {
            *to = self.resolve(*from);
        }
        if opcode.is_branch() {
            return None;
        }
        Some(Key::Pure(opcode, ty, args, extra))
    }

    /// After a store, a load from the same place gives what was stored.
    fn remember_store(&mut self, i: Inst, versions: &Versions) {
        let (address, value, offset) = match self.f.dfg.insts[i] {
            InstructionData::Store { opcode: Opcode::Store, args: [value, at], offset, .. } => {
                (at, value, i64::from(i32::from(offset)))
            }
            InstructionData::StoreNoOffset { opcode: Opcode::AtomicStore, args: [value, at], .. } => (at, value, 0),
            _ => return,
        };
        let Some(flags) = flags_of(self.f, i).filter(|f| !f.volatile()) else { return };
        let Some(region) = region_of(self.f, flags) else { return };
        let ty = self.f.dfg.value_type(value);
        let (base, offset) = self.place(address, offset);
        // Loads of what never changes have no version. The first store is the only one.
        let version = if matches!(region, region::FIXED | region::LENGTH) { 0 } else { versions.of(region) };
        let value = self.resolve(value);
        self.values.set(Key::Load(Opcode::Load, ty, base, offset, region, version), value);
    }
}
