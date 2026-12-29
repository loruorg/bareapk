//! Joins a product with the sum that uses it, which saves a step for each block of pixels.

use super::vm::{Bin, Code, Insn, Slot};

/// How far apart both steps may be. Products and sums of vectors are four apart.
const REACH: usize = 8;

pub(super) fn fuse(code: &mut Code) {
    let n = code.insns.len();
    let mut target = vec![false; n + 1];
    for i in &code.insns {
        if let Insn::Jump(t) | Insn::JumpIfNone(_, t) | Insn::Repeat(_, t) = i {
            target[*t as usize] = true;
        }
    }
    let mut gone = vec![false; n];
    for i in 0..n {
        let Insn::Bin(Bin::Add, to, a, b) = code.insns[i] else { continue };
        for (product, other) in [(a, b), (b, a)] {
            if product == other {
                break;
            }
            if let Some((j, x, y)) = source(&code.insns, &gone, &target, i, product)
                && (to == product || dead(code, &target, i, product))
            {
                gone[j] = true;
                code.insns[i] = Insn::MulAdd(to, x, y, other);
                break;
            }
        }
    }
    // Jumps go to the first step that is left.
    let mut place = vec![0u32; n + 1];
    let mut at = 0;
    for i in 0..n {
        place[i] = at;
        at += u32::from(!gone[i]);
    }
    place[n] = at;
    let mut i = 0;
    code.insns.retain_mut(|insn| {
        if let Insn::Jump(t) | Insn::JumpIfNone(_, t) | Insn::Repeat(_, t) = insn {
            *t = place[*t as usize];
        }
        i += 1;
        !gone[i - 1]
    });
}

/// The product that makes the register, when nothing between uses it or changes its factors.
fn source(
    insns: &[Insn],
    gone: &[bool],
    target: &[bool],
    i: usize,
    reg: Slot,
) -> Option<(usize, Slot, Slot)> {
    if target[i] {
        return None;
    }
    let mut written = Vec::with_capacity(REACH);
    for j in (i.saturating_sub(REACH)..i).rev() {
        if !gone[j] {
            let (writes, reads) = insns[j].touched();
            if writes == Some(reg) {
                let Insn::Bin(Bin::Mul, _, x, y) = insns[j] else { return None };
                return (!written.contains(&x) && !written.contains(&y)).then_some((j, x, y));
            }
            if insns[j].is_control() || reads.contains(&Some(reg)) {
                return None;
            }
            written.extend(writes);
        }
        if target[j] {
            return None;
        }
    }
    None
}

/// True when the register is written again before anyone reads it.
fn dead(code: &Code, target: &[bool], i: usize, reg: Slot) -> bool {
    for (k, insn) in code.insns.iter().enumerate().skip(i + 1) {
        if target[k] || insn.is_control() {
            return false;
        }
        let (writes, reads) = insn.touched();
        if reads.contains(&Some(reg)) {
            return false;
        }
        if writes == Some(reg) {
            return true;
        }
    }
    !code.output.contains(&reg)
}
