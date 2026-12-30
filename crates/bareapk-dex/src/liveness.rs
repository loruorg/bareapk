//! Which registers code still reads.

use std::collections::HashMap;

use crate::code::Code;
use crate::error::Result;
use crate::insn::{Insn, Payload};

/// A set of registers.
type Bits = Vec<u64>;

/// The registers that are alive at one place of a method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Live(Bits);

impl Live {
    pub fn has(&self, register: usize) -> bool {
        self.0.get(register / 64).is_some_and(|w| w >> (register % 64) & 1 != 0)
    }
}

/// The registers that an instruction reads, and those that it writes.
fn effects(i: &Insn) -> (Vec<u32>, Vec<u32>) {
    let (mut reads, mut writes) = (Vec::new(), Vec::new());
    for (n, (letter, r)) in i.op.registers.bytes().zip([i.a, i.b, i.c]).enumerate() {
        let r = u32::from(r);
        let pair = if letter.is_ascii_uppercase() { [r, r + 1] } else { [r, r] };
        let first = n == 0;
        // The first operand is the result, except for instructions that only read, and `x = x op y` does both.
        let only_reads = matches!(i.code, 0x0f..=0x11 | 0x1d | 0x1e | 0x26 | 0x27 | 0x2b | 0x2c | 0x32..=0x3d
            | 0x4b..=0x51 | 0x59..=0x5f | 0x67..=0x6d);
        let both = matches!(i.code, 0x1f | 0xb0..=0xcf);
        if !first || only_reads || both {
            reads.extend(pair);
        }
        if first && !only_reads {
            writes.extend(pair);
        }
    }
    reads.extend(i.args().map(u32::from));
    (reads, writes)
}

impl Code<'_> {
    /// The registers whose values can be read from the instruction at `pc` on.
    ///
    /// With `called`, the instruction is a call and the method in it runs already. That method has copies of its arguments, so
    /// they only count if something behind the call reads them too. The code must have passed [`check`](Self::check).
    pub fn live_at(&self, pc: u32, called: bool) -> Result<Live> {
        let words = usize::from(self.registers).div_ceil(64);
        let mut insns: Vec<(usize, Insn)> = Vec::new();
        let mut index = HashMap::new();
        let mut at = 0;
        while at < self.insns.len() {
            if matches!(self.insns[at], 0x0100 | 0x0200 | 0x0300) {
                at += Payload::decode(self.insns, at)?.units();
                continue;
            }
            let i = Insn::decode(self.insns, at)?;
            index.insert(at, insns.len());
            insns.push((at, i));
            at += i.units();
        }
        let find = |pc: i64| usize::try_from(pc).ok().and_then(|p| index.get(&p).copied());
        // Where each instruction can go. Everything in a protected range can go to its handlers.
        let mut next: Vec<Vec<usize>> = Vec::with_capacity(insns.len());
        for (n, (at, i)) in insns.iter().enumerate() {
            let mut to = Vec::new();
            if !i.ends_block() {
                to.extend((n + 1 < insns.len()).then_some(n + 1));
            }
            let base = *at as i64;
            match i.code {
                0x28..=0x2a | 0x32..=0x3d => to.extend(find(base + i64::from(i.offset))),
                0x2b | 0x2c => {
                    let cases = Payload::decode(self.insns, (base + i64::from(i.offset)) as usize)?.cases();
                    to.extend(cases.iter().filter_map(|(_, o)| find(base + i64::from(*o))));
                }
                _ => {}
            }
            next.push(to);
        }
        for t in self.tries() {
            let handlers: Vec<usize> =
                self.catches(&t)?.filter_map(|c| find(c.ok()?.address.into())).collect();
            for (n, (at, _)) in insns.iter().enumerate() {
                if (t.start as usize..t.start as usize + usize::from(t.count)).contains(at) {
                    next[n].extend(&handlers);
                }
            }
        }
        let effects: Vec<_> = insns.iter().map(|(_, i)| effects(i)).collect();
        let after = |live: &[Bits], n: usize| {
            let mut out = vec![0; words];
            for to in &next[n] {
                out.iter_mut().zip(&live[*to]).for_each(|(a, b)| *a |= b);
            }
            out
        };
        let mut live: Vec<Bits> = vec![vec![0; words]; insns.len()];
        // Backwards, so most methods need two rounds.
        let mut changed = true;
        while changed {
            changed = false;
            for n in (0..insns.len()).rev() {
                let mut now = after(&live, n);
                let (reads, writes) = &effects[n];
                // A handler sees the old value of what the instruction writes, so writes only end a life without one.
                let protected = next[n].len() > 1 && insns[n].1.code < 0x28;
                if !protected {
                    writes.iter().for_each(|r| now[*r as usize / 64] &= !(1 << (r % 64)));
                }
                reads.iter().for_each(|r| now[*r as usize / 64] |= 1 << (r % 64));
                if now != live[n] {
                    live[n] = now;
                    changed = true;
                }
            }
        }
        let Some(n) = find(pc.into()) else { return Ok(Live(vec![u64::MAX; words])) };
        let mut out = after(&live, n);
        // The result is not there yet.
        effects[n].1.iter().for_each(|r| out[*r as usize / 64] &= !(1 << (r % 64)));
        let is_call = matches!(insns[n].1.code, 0x6e..=0x72 | 0x74..=0x78);
        if !(is_call && called) {
            out.iter_mut().zip(&live[n]).for_each(|(a, b)| *a |= b);
        }
        Ok(Live(out))
    }
}
