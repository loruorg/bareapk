//! The checks that let an interpreter read code without looking at each operand again.

use crate::code::Code;
use crate::error::{Error, Result};
use crate::file::Dex;
use crate::insn::{Insn, Payload};
use crate::opcode::IndexKind;

impl Code<'_> {
    /// Checks the shape of the code. After it succeeds:
    ///
    /// - each path of execution stays on whole instructions and inside of the code,
    /// - each register operand is a register of the frame, pairs included,
    /// - each index is in its table,
    /// - each switch and array payload is complete, and its targets are instructions,
    /// - each exception handler starts at an instruction.
    ///
    /// It does not check the types of values.
    pub fn check(&self, dex: &Dex<'_>) -> Result<()> {
        let err = |what, pc: usize| Err(Error::Invalid { what, offset: pc });
        let size = self.insns.len();
        // One bit for each unit that starts an instruction.
        let mut starts = vec![0u64; size.div_ceil(64)];
        let mut jumps: Vec<(usize, i32)> = Vec::new();
        let mut payloads: Vec<(usize, i32, u16)> = Vec::new();
        let mut pc = 0;
        let mut falls = true;
        // Compilers align payloads with a `nop` that nothing reaches. Such a `nop` must not be a branch target.
        let mut padding = 0;
        while pc < size {
            let head = self.insns[pc];
            if matches!(head, 0x0100 | 0x0200 | 0x0300) {
                if falls {
                    return err("code that runs into switch or array data", pc);
                }
                unmark(&mut starts, pc, padding);
                padding = 0;
                pc += Payload::decode(self.insns, pc)?.units();
                continue;
            }
            let i = Insn::decode(self.insns, pc)?;
            starts[pc / 64] |= 1 << (pc % 64);
            for (letter, r) in i.op.registers.bytes().zip([i.a, i.b, i.c]) {
                let last = u32::from(r) + u32::from(letter.is_ascii_uppercase());
                if last >= u32::from(self.registers) {
                    return err("register that the method does not have", pc);
                }
            }
            if i.arg_count > 0 {
                let last = if i.is_range() {
                    u32::from(i.c) + u32::from(i.arg_count) - 1
                } else {
                    i.args().max().unwrap_or(0).into()
                };
                if last >= u32::from(self.registers) {
                    return err("argument register that the method does not have", pc);
                }
            }
            let limit = match i.op.index {
                IndexKind::None => u32::MAX,
                IndexKind::String => dex.string_count(),
                IndexKind::Type => dex.type_count(),
                IndexKind::Field => dex.field_count(),
                IndexKind::Method => dex.method_count(),
                IndexKind::CallSite => dex.call_site_count(),
                IndexKind::MethodHandle => dex.method_handle_count(),
                IndexKind::Proto => dex.proto_count(),
            };
            if i.op.index != IndexKind::None && i.index >= limit {
                return Err(Error::Index { what: "operand", index: i.index, size: limit });
            }
            match i.code {
                0x26 => payloads.push((pc, i.offset, 0x0300)),
                0x2b => payloads.push((pc, i.offset, 0x0100)),
                0x2c => payloads.push((pc, i.offset, 0x0200)),
                0x28..=0x2a | 0x32..=0x3d => jumps.push((pc, i.offset)),
                0xfa | 0xfb if i.proto >= dex.proto_count() => {
                    return Err(Error::Index { what: "prototype", index: i.proto, size: dex.proto_count() });
                }
                _ => {}
            }
            pc += i.units();
            if head == 0 && !falls {
                padding += 1;
                continue;
            }
            padding = 0;
            falls = !i.ends_block();
        }
        if falls {
            return err("code that runs past its end", size);
        }
        unmark(&mut starts, size, padding);
        let target = |pc: usize, offset: i32| -> Result<usize> {
            let to = pc as i64 + i64::from(offset);
            match usize::try_from(to) {
                Ok(to) if to < size => Ok(to),
                _ => err("branch out of the code", pc).map(|()| 0),
            }
        };
        let is_start = |pc: usize| pc < size && starts[pc / 64] >> (pc % 64) & 1 != 0;
        for (pc, offset, kind) in payloads {
            let at = target(pc, offset)?;
            if self.insns[at] != kind || !at.is_multiple_of(2) || is_start(at) {
                return err("reference to switch or array data", pc);
            }
            jumps.extend(Payload::decode(self.insns, at)?.cases().iter().map(|(_, offset)| (pc, *offset)));
        }
        for (pc, offset) in jumps {
            if !is_start(target(pc, offset)?) {
                return err("branch into the middle of an instruction", pc);
            }
        }
        for t in self.tries() {
            if t.start as usize + usize::from(t.count) > size {
                return err("range of an exception handler", t.start as usize);
            }
            for c in self.catches(&t)? {
                let c = c?;
                if !is_start(c.address as usize) {
                    return err("start of an exception handler", c.address as usize);
                }
                if let Some(ty) = c.ty.filter(|ty| *ty >= dex.type_count()) {
                    return Err(Error::Index { what: "exception type", index: ty, size: dex.type_count() });
                }
            }
        }
        Ok(())
    }
}

/// Takes the marks from the `count` units before `end`.
fn unmark(starts: &mut [u64], end: usize, count: usize) {
    for pc in end - count..end {
        starts[pc / 64] &= !(1 << (pc % 64));
    }
}
