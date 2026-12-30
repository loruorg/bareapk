//! What is known about registers at each instruction: the kinds that later code wants, and references that are not null.

use std::collections::HashMap;

use bareapk_dex::{Dex, Insn};

use crate::Refused;
use crate::flow::{Flow, is_call};
use crate::operands::{Bank, Kind, Operands, operands};

/// A set of small numbers.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Set(Vec<u64>);

impl Set {
    fn empty(size: usize) -> Set {
        Set(vec![0; size.div_ceil(64)])
    }

    fn full(size: usize) -> Set {
        Set(vec![u64::MAX; size.div_ceil(64)])
    }

    pub fn has(&self, n: usize) -> bool {
        self.0.get(n / 64).is_some_and(|w| w >> (n % 64) & 1 != 0)
    }

    fn add(&mut self, n: usize) {
        self.0[n / 64] |= 1 << (n % 64);
    }

    fn remove(&mut self, n: usize) {
        if let Some(w) = self.0.get_mut(n / 64) {
            *w &= !(1 << (n % 64));
        }
    }

    fn join(&mut self, other: &Set) {
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }

    fn meet(&mut self, other: &Set) {
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a &= b);
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.0.len() * 64).filter(|n| self.has(*n))
    }
}

/// The number of a register read as a kind, in the sets of wanted values.
fn place(register: u16, bank: Bank) -> usize {
    usize::from(register) * 4 + bank as usize
}

pub struct Facts {
    /// For each instruction, the kinds that the readers of its result want, as bits of [`Bank::bit`].
    pub wanted: Vec<u8>,
    /// For each instruction, the kind of the operand whose kind it does not tell itself.
    pub stored: Vec<Bank>,
    /// For each instruction, true if the reference that it uses as an object or array cannot be null.
    pub not_null: Vec<bool>,
    /// The calls of constructors of `String`, with the registers whose references later code reads.
    pub makes_string: HashMap<usize, Vec<u16>>,
    /// For each instruction, the register that it writes, and if the next one belongs to it.
    writes: Vec<Option<(u16, bool)>>,
    /// For each instruction of the method, but not for copies, the registers that it reads as one word.
    pub reads: Vec<Vec<u16>>,
    /// What is wanted at the start of each block.
    live: Vec<Set>,
    /// Values that are read before they are written, from the start of the code on.
    pub at_entry: Vec<(u16, Bank)>,
    /// The same from the head of each loop on.
    pub at_loops: HashMap<usize, Vec<(u16, Bank)>>,
}

fn is_string_constructor(dex: &Dex, i: &Insn) -> bool {
    let is = || {
        let m = dex.method(i.index).ok()?;
        let class = dex.type_name(m.class).ok()?;
        Some(class.as_bytes() == b"Ljava/lang/String;" && dex.string(m.name).ok()?.as_bytes() == b"<init>")
    };
    matches!(i.code, 0x70 | 0x76) && is().unwrap_or(false)
}

/// Which register an instruction uses as an object, so that it is not null after it.
pub fn object_of(code: u8, a: u16, b: u16, first: Option<u16>) -> Option<u16> {
    match code {
        0x1d | 0x1e | 0x26 => Some(a),
        0x21 | 0x44..=0x58 => Some(b),
        0x59..=0x5f => Some(b),
        0x6e..=0x70 | 0x72 | 0x74..=0x76 | 0x78 => first,
        _ => None,
    }
}

/// What the last writer of each register put there, and which registers cannot be null.
#[derive(Clone, PartialEq)]
struct State {
    /// Float or double values. All others are taken for integers.
    floats: Set,
    not_null: Set,
}

struct Analysis<'a> {
    flow: &'a Flow,
    operands: Vec<Operands>,
    registers: usize,
}

impl Facts {
    /// `object` is the register of `this`, if the code starts with it.
    pub fn new(
        dex: &Dex,
        flow: &Flow,
        registers: u16,
        result: u8,
        args: &[(u16, u8)],
        object: Option<u16>,
    ) -> Result<Facts, Refused> {
        let mut call = None;
        let mut all = Vec::with_capacity(flow.insns.len());
        for s in &flow.insns {
            all.push(operands(dex, &s.insn, call.as_ref(), result)?);
            if is_call(s.insn.code) || matches!(s.insn.code, 0x24 | 0x25) {
                call = Some(s.insn);
            }
        }
        // The code was checked, so every operand is inside of the frame. This only keeps mistakes away from the sets.
        let fits = |(r, k): &(u16, Kind)| usize::from(*r) + usize::from(k.is_wide()) < usize::from(registers);
        if !all.iter().all(|o| o.reads.iter().chain(&o.writes).all(fits)) {
            return Err(Refused::Damaged);
        }
        let narrow = |o: &Operands| o.reads.iter().filter(|r| !r.1.is_wide()).map(|r| r.0).collect();
        let reads = all.iter().map(narrow).collect();
        let writes = all.iter().map(|o| o.writes.map(|(r, k)| (r, k.is_wide()))).collect();
        let a = Analysis { flow, operands: all, registers: registers.into() };
        let mut start = State { floats: Set::empty(a.registers), not_null: Set::empty(a.registers) };
        args.iter().filter(|(_, l)| matches!(l, b'F' | b'D')).for_each(|(r, _)| start.floats.add((*r).into()));
        object.into_iter().for_each(|r| start.not_null.add(r.into()));
        let (stored, not_null) = a.forward(start);
        let mut makes_string: HashMap<usize, Vec<u16>> = (0..flow.insns.len())
            .filter(|n| is_string_constructor(dex, &flow.insns[*n].insn))
            .map(|n| (n, Vec::new()))
            .collect();
        let (wanted, at) = a.backward(&stored, &mut makes_string);
        let live = |b: usize| at[b].iter().map(|n| ((n / 4) as u16, Bank::ALL[n % 4])).collect();
        let loops = (0..flow.blocks.len()).filter(|b| flow.blocks[*b].is_loop);
        let at_loops = loops.map(|b| (b, live(b))).collect();
        let at_entry = live(flow.entry);
        Ok(Facts { wanted, stored, not_null, makes_string, writes, reads, live: at, at_entry, at_loops })
    }

    /// The registers that an instruction writes.
    pub fn written(&self, n: usize) -> impl Iterator<Item = u16> {
        self.writes[n].into_iter().flat_map(|(r, is_wide)| r..=r + u16::from(is_wide))
    }

    /// True if a word that the register has at the start of a block is read later. For blocks of the method, not for copies.
    pub fn is_live(&self, block: usize, register: u16) -> bool {
        [Bank::Int, Bank::Float].iter().any(|b| self.live[block].has(place(register, *b)))
    }

    /// Appends what is known about an instruction, for a copy of it at the end of the list. A copy is on fewer ways, so
    /// everything holds there too.
    pub fn copy(&mut self, n: usize) {
        let to = self.wanted.len();
        self.wanted.push(self.wanted[n]);
        self.stored.push(self.stored[n]);
        self.not_null.push(self.not_null[n]);
        self.writes.push(self.writes[n]);
        if let Some(readers) = self.makes_string.get(&n).cloned() {
            self.makes_string.insert(to, readers);
        }
    }
}

impl Analysis<'_> {
    /// The effect of an instruction on the state, without exceptions.
    fn step(&self, n: usize, s: &mut State) {
        let (o, insn) = (&self.operands[n], &self.flow.insns[n].insn);
        if let Some(r) = object_of(insn.code, insn.a, insn.b, insn.args().next()) {
            s.not_null.add(r.into());
        }
        let Some((to, kind)) = o.writes else { return };
        let to = usize::from(to);
        let from = usize::from(insn.b);
        let is_float = match kind {
            Kind::Is(b) => matches!(b, Bank::Float | Bank::Double),
            // The readers decide about constants and elements. Only a move knows more.
            Kind::Any { .. } => o.is_move && s.floats.has(from),
        };
        let is_object = match insn.code {
            0x1a..=0x1c | 0x22 | 0x23 | 0x0d => true,
            0x07..=0x09 => s.not_null.has(from),
            _ => false,
        };
        for r in to..=to + usize::from(kind.is_wide()) {
            s.floats.remove(r);
            s.not_null.remove(r);
        }
        if is_float {
            s.floats.add(to);
        }
        if is_object {
            s.not_null.add(to);
        }
    }

    /// Finds the kinds of stored values, and references that are not null.
    fn forward(&self, start: State) -> (Vec<Bank>, Vec<bool>) {
        let flow = self.flow;
        let top = State { floats: Set::empty(self.registers), not_null: Set::full(self.registers) };
        let mut at: Vec<State> = vec![top; flow.blocks.len()];
        at[0] = start.clone();
        let mut reached = vec![false; flow.blocks.len()];
        reached[0] = true;
        let order = flow.order();
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order {
                if !reached[b] {
                    continue;
                }
                let mut s = at[b].clone();
                let mut flow_to = |to: usize, s: &State| {
                    let mut now = at[to].clone();
                    now.floats.join(&s.floats);
                    now.not_null.meet(&s.not_null);
                    if now != at[to] || !reached[to] {
                        at[to] = now;
                        reached[to] = true;
                        changed = true;
                    }
                };
                for n in flow.blocks[b].insns.clone() {
                    if let Some(c) = flow.insns[n].catches {
                        flow.catches[c].iter().for_each(|to| flow_to(*to, &s));
                    }
                    self.step(n, &mut s);
                }
                let last = &flow.insns[flow.blocks[b].insns.end - 1].insn;
                for (i, to) in flow.blocks[b].next.iter().enumerate() {
                    let mut s = s.clone();
                    // The jump comes first in the list, then the next instruction.
                    if last.code == 0x38 && i == 1 || last.code == 0x39 && i == 0 {
                        s.not_null.add(last.a.into());
                    }
                    flow_to(*to, &s);
                }
            }
        }
        let (mut stored, mut not_null) = (vec![Bank::Int; flow.insns.len()], vec![false; flow.insns.len()]);
        for (b, block) in flow.blocks.iter().enumerate() {
            let mut s = at[b].clone();
            for n in block.insns.clone() {
                let insn = &flow.insns[n].insn;
                if let Some((r, Kind::Any { wide })) = self.operands[n].reads.iter().find(|r| !matches!(r.1, Kind::Is(_))) {
                    stored[n] = match (s.floats.has((*r).into()), wide) {
                        (true, true) => Bank::Double,
                        (true, false) => Bank::Float,
                        (false, true) => Bank::Long,
                        (false, false) => Bank::Int,
                    };
                }
                let object = object_of(insn.code, insn.a, insn.b, insn.args().next());
                not_null[n] = object.is_some_and(|r| s.not_null.has(r.into()));
                self.step(n, &mut s);
            }
        }
        (stored, not_null)
    }

    /// The values that are wanted before an instruction, from those after it.
    fn before(&self, n: usize, live: &mut Set, at: &[Set], stored: &[Bank]) -> u8 {
        let o = &self.operands[n];
        let mut wanted = 0;
        if let Some((to, kind)) = o.writes {
            let banks = if kind.is_wide() { [Bank::Long, Bank::Double] } else { [Bank::Int, Bank::Float] };
            for b in banks {
                if live.has(place(to, b)) {
                    wanted |= b.bit();
                }
            }
            for r in to..=to + u16::from(kind.is_wide()) {
                Bank::ALL.iter().for_each(|b| live.remove(place(r, *b)));
            }
            if let Some(below) = to.checked_sub(1) {
                live.remove(place(below, Bank::Long));
                live.remove(place(below, Bank::Double));
            }
        }
        if let Some(c) = self.flow.insns[n].catches {
            self.flow.catches[c].iter().for_each(|h| live.join(&at[*h]));
        }
        for (r, kind) in &o.reads {
            match kind {
                Kind::Is(b) => live.add(place(*r, *b)),
                Kind::Any { .. } if o.is_move => {
                    Bank::ALL.iter().filter(|b| wanted & b.bit() != 0).for_each(|b| live.add(place(*r, *b)));
                }
                Kind::Any { .. } => live.add(place(*r, stored[n])),
            }
        }
        wanted
    }

    fn backward(
        &self,
        stored: &[Bank],
        makes_string: &mut HashMap<usize, Vec<u16>>,
    ) -> (Vec<u8>, Vec<Set>) {
        let size = self.registers * 4;
        let flow = self.flow;
        let mut order = flow.order();
        order.reverse();
        let mut wanted = vec![0; flow.insns.len()];
        // What is wanted at the start of each block.
        let mut at = vec![Set::empty(size); flow.blocks.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order {
                let mut live = Set::empty(size);
                flow.blocks[b].next.iter().for_each(|to| live.join(&at[*to]));
                for n in flow.blocks[b].insns.clone().rev() {
                    if let Some(readers) = makes_string.get_mut(&n) {
                        let ints = live.iter().filter(|p| p % 4 == Bank::Int as usize);
                        *readers = ints.map(|p| (p / 4) as u16).collect();
                    }
                    wanted[n] = self.before(n, &mut live, &at, stored);
                }
                if at[b] != live {
                    at[b] = live;
                    changed = true;
                }
            }
        }
        (wanted, at)
    }
}
