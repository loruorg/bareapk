//! Translation of vector instructions. What has no short form on the host stays with the interpreter.
//!
//! An instruction that works on 64 bits clears the upper half of its result.

use super::super::inst::*;
use super::asm::*;
use super::emit::Emit;

/// Operations with one instruction of the host: map and code for lanes of 1, 2, 4 and 8 bytes. Zero means none.
fn plain(op: V3) -> Option<(u8, [u8; 4])> {
    Some(match op {
        V3::Add => (1, [0xfc, 0xfd, 0xfe, 0xd4]),
        V3::Sub => (1, [0xf8, 0xf9, 0xfa, 0xfb]),
        V3::Cmeq => (1, [0x74, 0x75, 0x76, 0]),
        V3::Cmgt => (1, [0x64, 0x65, 0x66, 0]),
        V3::Smax => (2, [0x3c, 0, 0x3d, 0]),
        V3::Smin => (2, [0x38, 0, 0x39, 0]),
        V3::Umax => (2, [0, 0x3e, 0x3f, 0]),
        V3::Umin => (2, [0, 0x3a, 0x3b, 0]),
        V3::Mul => (1, [0, 0xd5, 0, 0]),
        V3::Urhadd => (1, [0xe0, 0xe3, 0, 0]),
        _ => return None,
    })
}

impl Emit<'_> {
    pub(super) fn vector(&mut self, i: &Inst) -> bool {
        match *i {
            // The forms with one lane of 8 bytes are those of a whole register with an empty upper half.
            Inst::V3 { op, q, scalar, size, rd, rn, rm } => {
                if scalar && size != 3 {
                    return false;
                }
                self.v3(op, q && !scalar, size, rd, rn, rm)
            }
            Inst::V3Fp { op, q, scalar, double, rd, rn, rm } => {
                let n = self.vvalue(rn, 0);
                let m = self.vvalue(rm, 1);
                if n != 0 {
                    self.a.vmov(0, n);
                }
                if m != 1 {
                    self.a.vmov(1, m);
                }
                self.v3fp(op, q, scalar, double, rd)
            }
            Inst::V3Wide { op, q, scalar: false, size, rd, rn, rm } => {
                self.wide(op, q, size, rd, rn, rm, None)
            }
            Inst::V2 { op, q, scalar, size, rd, rn } => self.v2(op, q, scalar, size, rd, rn),
            Inst::V2Fp { op, q, scalar, double, rd, rn } => self.v2fp(op, q, scalar, double, rd, rn),
            Inst::Across { op, q, size, rd, rn } => self.across(op, q, size, rd, rn),
            Inst::AddPair { rd, rn } => {
                let n = self.vvalue(rn, 0);
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(n), 0xee);
                self.a.vi(0xd4, 0, n, Rm::Reg(1));
                self.a.vlow64(0, 0);
                self.vput(rd, 0);
                true
            }
            Inst::FpPair { op: V3Fp::Addp, double, rd, rn } => {
                let n = self.vvalue(rn, 0);
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(n), if double { 0xee } else { 0xe5 });
                self.a.vfp(0x58, double, true, 0, n, Rm::Reg(1));
                if double {
                    self.a.vlow64(0, 0)
                } else {
                    self.a.vlow32(0, 0)
                }
                self.vput(rd, 0);
                true
            }
            Inst::VIndexed { op, q, scalar, size, rd, rn, rm, lane } => match op {
                VIndexed::Fp(f) => {
                    let double = size == 3;
                    if matches!(f, V3Fp::Mulx) {
                        return false;
                    }
                    self.broadcast(size, 1, rm, lane);
                    let n = self.vvalue(rn, 0);
                    self.a.vmov(0, n);
                    self.v3fp(f, q, scalar, double, rd)
                }
                VIndexed::Same(V3::Mul | V3::Mla | V3::Mls) => {
                    let VIndexed::Same(s) = op else { return false };
                    self.broadcast(size, 1, rm, lane);
                    let n = self.vvalue(rn, 0);
                    let (map, code) = if size == 1 { (1, 0xd5) } else { (2, 0x40) };
                    self.a.vex(Pp::P66, map, false, false, code, 0, n, Rm::Reg(1), 0);
                    self.accumulate(s, size, rd);
                    self.finish(q, rd, 0)
                }
                VIndexed::Wide(w) if !scalar => self.wide(w, q, size, rd, rn, rm, Some(lane)),
                _ => false,
            },
            Inst::VShift { op, q, scalar, size, rd, rn, amount } => {
                if scalar && size != 3 {
                    return false;
                }
                self.shift(op, q && !scalar, size, rd, rn, amount)
            }
            Inst::VImm { op, q, rd, imm } => {
                self.a.mov_imm(RAX, imm);
                self.a.vmov_from(true, 0, Rm::Reg(RAX));
                if q || op != VImmediate::Mov {
                    self.a.vi38(0x59, 0, 0, Rm::Reg(0));
                }
                match op {
                    VImmediate::Mov => {}
                    VImmediate::Orr => self.a.vi(0xeb, 0, 0, self.vplace(rd)),
                    VImmediate::Bic => self.a.vi(0xdf, 0, 0, self.vplace(rd)),
                }
                if op != VImmediate::Mov {
                    return self.finish(q, rd, 0);
                }
                self.vput(rd, 0);
                true
            }
            Inst::Dup { q, scalar, size, rd, rn, lane } => {
                self.broadcast(size, 0, rn, lane);
                if scalar {
                    // One lane, the rest is zero.
                    match size {
                        3 => self.a.vlow64(0, 0),
                        2 => self.a.vlow32(0, 0),
                        _ => {
                            self.extract(size, Rm::Reg(RAX), 0, 0);
                            self.a.vmov_from(false, 0, Rm::Reg(RAX));
                        }
                    }
                    self.vput(rd, 0);
                    return true;
                }
                self.finish(q, rd, 0)
            }
            Inst::DupGeneral { q, size, rd, rn } => {
                let n = self.value(rn, RAX);
                self.a.vmov_from(size == 3, 0, Rm::Reg(n));
                self.a.vi38([0x78, 0x79, 0x58, 0x59][size as usize], 0, 0, Rm::Reg(0));
                self.finish(q, rd, 0)
            }
            Inst::Ins { size, rd, rn, to, from } => {
                let n = self.vvalue(rn, 0);
                self.extract(size, Rm::Reg(RAX), n, from);
                let old = self.vvalue(rd, 0);
                self.insert(size, 0, old, Rm::Reg(RAX), to);
                self.vput(rd, 0);
                true
            }
            Inst::InsGeneral { size, rd, rn, lane } => {
                let n = self.value(rn, RAX);
                let old = self.vvalue(rd, 0);
                self.insert(size, 0, old, Rm::Reg(n), lane);
                self.vput(rd, 0);
                true
            }
            Inst::MovLane { sf, signed, size, rd, rn, lane } => {
                if rd == 31 {
                    return true;
                }
                let n = self.vvalue(rn, 0);
                self.extract(size, Rm::Reg(RAX), n, lane);
                if signed {
                    self.a.movsx(sf, size, RAX, Rm::Reg(RAX));
                }
                self.put(rd, RAX);
                true
            }
            Inst::Permute { op, q, size, rd, rn, rm } => self.permute(op, q, size, rd, rn, rm),
            Inst::Ext { q, rd, rn, rm, at } => {
                let n = self.vvalue(rn, 0);
                let m = self.vvalue(rm, 1);
                if q {
                    self.a.vi3a(0x0f, 0, m, Rm::Reg(n), at);
                } else {
                    self.a.vi(0x6c, 0, n, Rm::Reg(m));
                    self.a.vshift_imm(0x73, 3, 0, 0, at);
                    self.a.vlow64(0, 0);
                }
                self.vput(rd, 0);
                true
            }
            Inst::Table { q, keep: false, regs: 1, rd, rn, rm } => {
                let m = self.vvalue(rm, 1);
                self.a.vi(0xdc, 1, m, Rm::Near(self.consts.table_limit));
                let n = self.vvalue(rn, 0);
                self.a.vi38(0x00, 0, n, Rm::Reg(1));
                self.finish(q, rd, 0)
            }
            Inst::Crypto { op, rd, rn, .. } => {
                match op {
                    Crypto::Aese | Crypto::Aesd => {
                        let d = self.vvalue(rd, 0);
                        self.a.vi(0xef, 0, d, self.vplace(rn));
                        self.a.vzero(1);
                        self.a.vi38(if op == Crypto::Aese { 0xdd } else { 0xdf }, 0, 0, Rm::Reg(1));
                    }
                    Crypto::Aesmc => {
                        // The last round back and one round forward leave only the mixing of columns.
                        let n = self.vvalue(rn, 0);
                        self.a.vzero(1);
                        self.a.vi38(0xdf, 0, n, Rm::Reg(1));
                        self.a.vi38(0xdc, 0, 0, Rm::Reg(1));
                    }
                    Crypto::Aesimc => self.a.vi38(0xdb, 0, 0, self.vplace(rn)),
                    _ => return false,
                }
                self.vput(rd, 0);
                true
            }
            _ => false,
        }
    }

    /// Stores a result, with a zero upper half for the 64-bit form.
    fn finish(&mut self, q: bool, rd: u8, from: u8) -> bool {
        if !q {
            self.a.vlow64(from, from);
        }
        self.vput(rd, from);
        true
    }

    /// Fills `to` with one lane of a register.
    fn broadcast(&mut self, size: u8, to: u8, r: u8, lane: u8) {
        let v = self.vvalue(r, to);
        match size {
            3 => self.a.vpshuf(Pp::P66, to, Rm::Reg(v), if lane == 0 { 0x44 } else { 0xee }),
            2 => self.a.vpshuf(Pp::P66, to, Rm::Reg(v), lane * 0x55),
            _ => {
                let mut from = v;
                if lane != 0 {
                    self.a.vshift_imm(0x73, 3, to, v, lane << size);
                    from = to;
                }
                self.a.vi38(0x78 + size, to, 0, Rm::Reg(from));
            }
        }
    }

    /// Adds XMM0 to the target for the forms that do so.
    fn accumulate(&mut self, op: V3, size: u8, rd: u8) {
        let d = self.vplace(rd);
        match op {
            V3::Mla | V3::Saba | V3::Uaba => self.a.vi([0xfc, 0xfd, 0xfe, 0xd4][size as usize], 0, 0, d),
            V3::Mls => {
                let d = self.vvalue(rd, 1);
                self.a.vi([0xf8, 0xf9, 0xfa, 0xfb][size as usize], 0, d, Rm::Reg(0));
            }
            _ => {}
        }
    }

    fn v3(&mut self, op: V3, q: bool, size: u8, rd: u8, rn: u8, rm: u8) -> bool {
        let s = size as usize;
        let n = self.vvalue(rn, 0);
        // Bitwise operations.
        match op {
            V3::And | V3::Orr | V3::Eor => {
                let code = match op {
                    V3::And => 0xdb,
                    V3::Orr => 0xeb,
                    _ => 0xef,
                };
                self.a.vi(code, 0, n, self.vplace(rm));
                return self.finish(q, rd, 0);
            }
            V3::Bic => {
                let m = self.vvalue(rm, 1);
                self.a.vi(0xdf, 0, m, Rm::Reg(n));
                return self.finish(q, rd, 0);
            }
            V3::Orn => {
                self.a.vones(2);
                self.a.vi(0xef, 1, 2, self.vplace(rm));
                self.a.vi(0xeb, 0, n, Rm::Reg(1));
                return self.finish(q, rd, 0);
            }
            V3::Bsl | V3::Bit | V3::Bif => {
                // Where the mask is one, `yes`; else `no`: ((yes ^ no) & mask) ^ no.
                let (mask, yes, no) = match op {
                    V3::Bsl => (rd, rn, rm),
                    V3::Bit => (rm, rn, rd),
                    _ => (rm, rd, rn),
                };
                let no = self.vvalue(no, 1);
                self.a.vi(0xef, 0, no, self.vplace(yes));
                self.a.vi(0xdb, 0, 0, self.vplace(mask));
                self.a.vi(0xef, 0, 0, Rm::Reg(no));
                return self.finish(q, rd, 0);
            }
            _ => {}
        }
        if let Some((map, codes)) = plain(op)
            && codes[s] != 0
        {
            self.a.vex(Pp::P66, map, false, false, codes[s], 0, n, self.vplace(rm), 0);
            return self.finish(q, rd, 0);
        }
        let m = self.vvalue(rm, 1);
        let c = self.consts;
        match (op, size) {
            (V3::Smax, 1) => self.a.vi(0xee, 0, n, Rm::Reg(m)),
            (V3::Smin, 1) => self.a.vi(0xea, 0, n, Rm::Reg(m)),
            (V3::Umax, 0) => self.a.vi(0xde, 0, n, Rm::Reg(m)),
            (V3::Umin, 0) => self.a.vi(0xda, 0, n, Rm::Reg(m)),
            (V3::Cmeq, 3) => self.a.vi38(0x29, 0, n, Rm::Reg(m)),
            (V3::Cmgt, 3) => self.a.vi38(0x37, 0, n, Rm::Reg(m)),
            (V3::Mul | V3::Mla | V3::Mls, 2) => {
                self.a.vi38(0x40, 0, n, Rm::Reg(m));
                self.accumulate(op, size, rd);
            }
            (V3::Mla | V3::Mls, 1) => {
                self.a.vi(0xd5, 0, n, Rm::Reg(m));
                self.accumulate(op, size, rd);
            }
            (V3::Mul | V3::Mla | V3::Mls, 0) => {
                // The odd bytes in the upper halves of words, and the even ones.
                self.a.vi(0xd5, 2, n, Rm::Reg(m));
                self.a.vi(0xdb, 2, 2, Rm::Near(c.low_bytes));
                self.a.vshift_imm(0x71, 2, 0, n, 8);
                self.a.vshift_imm(0x71, 2, 1, m, 8);
                self.a.vi(0xd5, 0, 0, Rm::Reg(1));
                self.a.vshift_imm(0x71, 6, 0, 0, 8);
                self.a.vi(0xeb, 0, 0, Rm::Reg(2));
                self.accumulate(op, size, rd);
            }
            (V3::Cmge, _) => {
                // Not less.
                let code: (u8, u8) = [(1, 0x64), (1, 0x65), (1, 0x66), (2, 0x37)][s];
                self.a.vex(Pp::P66, code.0, false, false, code.1, 0, m, Rm::Reg(n), 0);
                self.a.vones(1);
                self.a.vi(0xef, 0, 0, Rm::Reg(1));
            }
            (V3::Cmhs | V3::Cmhi, 0..=2) => {
                // At least as large: the larger one is the first. Larger: not "the other is at least as large".
                let (map, codes) = (if size == 0 { 1 } else { 2 }, [0xde, 0x3e, 0x3f]);
                self.a.vex(Pp::P66, map, false, false, codes[s], 2, n, Rm::Reg(m), 0);
                self.a.vi(0x74 + size, 0, 2, Rm::Reg(if op == V3::Cmhs { n } else { m }));
                if op == V3::Cmhi {
                    self.a.vones(1);
                    self.a.vi(0xef, 0, 0, Rm::Reg(1));
                }
            }
            (V3::Cmhi | V3::Cmhs, _) => {
                let swap = op == V3::Cmhs;
                self.a.vi(0xef, 2, n, Rm::Near(c.sign_d));
                self.a.vi(0xef, 1, m, Rm::Near(c.sign_d));
                let (x, y) = if swap { (1, 2) } else { (2, 1) };
                self.a.vi38(0x37, 0, x, Rm::Reg(y));
                if swap {
                    self.a.vones(1);
                    self.a.vi(0xef, 0, 0, Rm::Reg(1));
                }
            }
            (V3::Cmtst, _) => {
                self.a.vi(0xdb, 0, n, Rm::Reg(m));
                self.a.vzero(1);
                if size == 3 {
                    self.a.vi38(0x29, 0, 0, Rm::Reg(1))
                } else {
                    self.a.vi(0x74 + size, 0, 0, Rm::Reg(1))
                }
                self.a.vones(1);
                self.a.vi(0xef, 0, 0, Rm::Reg(1));
            }
            (V3::Uabd | V3::Uaba, 0 | 1) => {
                let code = if size == 0 { 0xd8 } else { 0xd9 };
                self.a.vi(code, 2, n, Rm::Reg(m));
                self.a.vi(code, 0, m, Rm::Reg(n));
                self.a.vi(0xeb, 0, 0, Rm::Reg(2));
                self.accumulate(op, size, rd);
            }
            (V3::Uabd | V3::Uaba | V3::Sabd | V3::Saba, 0..=2) => {
                let signed = matches!(op, V3::Sabd | V3::Saba);
                let max: (u8, u8) = match (signed, size) {
                    (true, 0) => (2, 0x3c),
                    (true, 1) => (1, 0xee),
                    (true, _) => (2, 0x3d),
                    _ => (2, 0x3f),
                };
                let min: (u8, u8) = match (signed, size) {
                    (true, 0) => (2, 0x38),
                    (true, 1) => (1, 0xea),
                    (true, _) => (2, 0x39),
                    _ => (2, 0x3b),
                };
                self.a.vex(Pp::P66, max.0, false, false, max.1, 2, n, Rm::Reg(m), 0);
                self.a.vex(Pp::P66, min.0, false, false, min.1, 0, n, Rm::Reg(m), 0);
                self.a.vi([0xf8, 0xf9, 0xfa][s], 0, 2, Rm::Reg(0));
                self.accumulate(op, size, rd);
            }
            (V3::Uhadd, 0 | 1) => {
                // The average rounded up, less one where the lowest bits differ.
                self.a.vi(0xef, 2, n, Rm::Reg(m));
                self.a.vi(0xdb, 2, 2, Rm::Near(if size == 0 { c.ones_b } else { c.ones_h }));
                self.a.vi(if size == 0 { 0xe0 } else { 0xe3 }, 0, n, Rm::Reg(m));
                self.a.vi([0xf8, 0xf9][s], 0, 0, Rm::Reg(2));
            }
            (V3::Addp, _) if q || size == 3 => match size {
                3 => {
                    self.a.vi(0x6c, 2, n, Rm::Reg(m));
                    self.a.vi(0x6d, 0, n, Rm::Reg(m));
                    self.a.vi(0xd4, 0, 0, Rm::Reg(2));
                }
                2 => self.a.vi38(0x02, 0, n, Rm::Reg(m)),
                1 => self.a.vi38(0x01, 0, n, Rm::Reg(m)),
                _ => {
                    // Sums of neighbours in words, of which the low bytes count.
                    self.pair_bytes(2, n);
                    self.pair_bytes(0, m);
                    self.a.vi(0x67, 0, 2, Rm::Reg(0));
                }
            },
            (V3::Umaxp | V3::Uminp | V3::Smaxp | V3::Sminp, 0) if q => {
                self.a.vi38(0x00, 2, n, Rm::Near(c.even_b));
                self.a.vmov(0, n);
                self.a.vi38(0x00, 0, 0, Rm::Near(c.odd_b));
                let code: (u8, u8) = match op {
                    V3::Umaxp => (1, 0xde),
                    V3::Uminp => (1, 0xda),
                    V3::Smaxp => (2, 0x3c),
                    _ => (2, 0x38),
                };
                self.a.vex(Pp::P66, code.0, false, false, code.1, 2, 2, Rm::Reg(0), 0);
                let m = self.vvalue(rm, 1);
                self.a.vi38(0x00, 0, m, Rm::Near(c.even_b));
                self.a.vi38(0x00, 1, m, Rm::Near(c.odd_b));
                self.a.vex(Pp::P66, code.0, false, false, code.1, 0, 0, Rm::Reg(1), 0);
                self.a.vi(0x6c, 0, 2, Rm::Reg(0));
            }
            _ => return false,
        }
        self.finish(q, rd, 0)
    }

    /// Adds neighbouring bytes and keeps the low byte of each sum in a word.
    fn pair_bytes(&mut self, to: u8, from: u8) {
        self.a.vshift_imm(0x71, 2, to, from, 8);
        self.a.vi(0xfc, to, to, Rm::Reg(from));
        self.a.vi(0xdb, to, to, Rm::Near(self.consts.low_bytes));
    }

    /// Floating point on XMM0 and XMM1.
    fn v3fp(&mut self, op: V3Fp, q: bool, scalar: bool, double: bool, rd: u8) -> bool {
        if !q && !scalar {
            // Whatever is in the upper halves must not raise a fault.
            self.a.vlow64(0, 0);
            self.a.vlow64(1, 1);
        }
        let c = self.consts;
        let compare = |e: &mut Emit<'_>, swap: bool, kind: u8| {
            let (x, y) = if swap { (1, 0) } else { (0, 1) };
            e.a.vfp_imm(0xc2, double, scalar, 0, x, Rm::Reg(y), kind);
        };
        match op {
            V3Fp::Add => self.a.vfp(0x58, double, scalar, 0, 0, Rm::Reg(1)),
            V3Fp::Sub => self.a.vfp(0x5c, double, scalar, 0, 0, Rm::Reg(1)),
            V3Fp::Mul => self.a.vfp(0x59, double, scalar, 0, 0, Rm::Reg(1)),
            // Zero divided by zero in the unused half would be a fault.
            V3Fp::Div if q => self.a.vfp(0x5e, double, false, 0, 0, Rm::Reg(1)),
            V3Fp::Mla | V3Fp::Mls => {
                let d = self.vvalue(rd, 2);
                self.a.vmov(2, d);
                if !q {
                    self.a.vlow64(2, 2);
                }
                let code = match (op == V3Fp::Mla, scalar) {
                    (true, false) => 0xb8,
                    (true, true) => 0xb9,
                    (false, false) => 0xbc,
                    (false, true) => 0xbd,
                };
                self.a.vex(Pp::P66, 2, double, false, code, 2, 0, Rm::Reg(1), 0);
                self.a.vmov(0, 2);
            }
            // The kinds without a fault for a quiet NaN: equal, and greater and "at least" with the operands exchanged.
            V3Fp::CmEq => compare(self, false, 0),
            V3Fp::CmGe => compare(self, true, 18),
            V3Fp::CmGt => compare(self, true, 17),
            V3Fp::AcGe | V3Fp::AcGt => {
                let abs = Rm::Near(if double { c.abs_d } else { c.abs_s });
                self.a.vi(0xdb, 0, 0, abs);
                self.a.vi(0xdb, 1, 1, abs);
                compare(self, true, if op == V3Fp::AcGe { 18 } else { 17 });
            }
            V3Fp::Abd => {
                self.a.vfp(0x5c, double, scalar, 0, 0, Rm::Reg(1));
                self.a.vi(0xdb, 0, 0, Rm::Near(if double { c.abs_d } else { c.abs_s }));
            }
            V3Fp::Max | V3Fp::Min | V3Fp::MaxNm | V3Fp::MinNm => {
                // Lanes with a NaN or with equal numbers, which may be two zeros, are rare.
                let back = self.a.label();
                let slow = self.slow(back);
                // Bits where the lanes are equal or not comparable: 8 is "equal, or unordered".
                self.a.vfp_imm(0xc2, double, false, 2, 0, Rm::Reg(1), 8);
                self.a.vi38(0x17, 2, 0, Rm::Reg(2));
                let max = matches!(op, V3Fp::Max | V3Fp::MaxNm);
                if q {
                    let common = self.a.label();
                    self.a.jcc(Cc::E, common);
                    // Equal numbers that are not zero have equal bits, and then every choice is right.
                    self.a.vi(0xef, 2, 0, Rm::Reg(1));
                    self.a.vi38(0x17, 2, 0, Rm::Reg(2));
                    self.a.jcc(Cc::Ne, slow);
                    self.a.bind(common);
                } else {
                    // The unused halves are equal, so the test says nothing for them.
                    self.a.jmp(slow);
                    self.a.bind(back);
                    return true;
                }
                self.a.vfp(if max { 0x5f } else { 0x5d }, double, false, 0, 0, Rm::Reg(1));
                self.vput(rd, 0);
                self.a.bind(back);
                return true;
            }
            V3Fp::Addp if q => {
                self.a.vex(if double { Pp::P66 } else { Pp::F2 }, 1, false, false, 0x7c, 0, 0, Rm::Reg(1), 0);
            }
            _ => return false,
        }
        if scalar {
            if double {
                self.a.vlow64(0, 0);
            } else {
                self.a.vlow32(0, 0);
            }
        }
        let compares = matches!(op, V3Fp::CmEq | V3Fp::CmGe | V3Fp::CmGt | V3Fp::AcGe | V3Fp::AcGt);
        let back = if compares { None } else { self.check_nan(double) };
        self.finish(q || scalar, rd, 0);
        if let Some(l) = back {
            self.a.bind(l);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn wide(&mut self, op: V3Wide, q: bool, size: u8, rd: u8, rn: u8, rm: u8, lane: Option<u8>) -> bool {
        use V3Wide::*;
        if op == Pmull {
            if size != 3 {
                return false;
            }
            let n = self.vvalue(rn, 0);
            self.a.vi3a(0x44, 0, n, self.vplace(rm), if q { 0x11 } else { 0 });
            self.vput(rd, 0);
            return true;
        }
        let signed = matches!(op, Saddl | Saddw | Ssubl | Ssubw | Sabal | Sabdl | Smull | Smlal | Smlsl);
        let known = matches!(
            op,
            Saddl
                | Uaddl
                | Saddw
                | Uaddw
                | Ssubl
                | Usubl
                | Ssubw
                | Usubw
                | Smull
                | Umull
                | Smlal
                | Umlal
                | Smlsl
                | Umlsl
        );
        if !known {
            return false;
        }
        // Both operands with wide lanes, in XMM0 and XMM1.
        let code = (if signed { 0x20 } else { 0x30 }) + [0u8, 3, 5][size as usize];
        let widen = |e: &mut Emit<'_>, to: u8, r: u8| {
            let mut v = e.vvalue(r, to);
            if q {
                e.a.vpshuf(Pp::P66, to, Rm::Reg(v), 0xee);
                v = to;
            }
            e.a.vi38(code, to, 0, Rm::Reg(v));
        };
        if let Some(lane) = lane {
            self.broadcast(size, 1, rm, lane);
            self.a.vi38(code, 1, 0, Rm::Reg(1));
        } else {
            widen(self, 1, rm);
        }
        if matches!(op, Saddw | Uaddw | Ssubw | Usubw) {
            let n = self.vvalue(rn, 0);
            self.a.vmov(0, n);
        } else {
            widen(self, 0, rn);
        }
        let add = [0xfd, 0xfe, 0xd4][size as usize];
        let sub = [0xf9, 0xfa, 0xfb][size as usize];
        match op {
            Saddl | Uaddl | Saddw | Uaddw => self.a.vi(add, 0, 0, Rm::Reg(1)),
            Ssubl | Usubl | Ssubw | Usubw => self.a.vi(sub, 0, 0, Rm::Reg(1)),
            _ => {
                match (size, signed) {
                    (0, _) => self.a.vi(0xd5, 0, 0, Rm::Reg(1)),
                    (1, _) => self.a.vi38(0x40, 0, 0, Rm::Reg(1)),
                    (_, true) => self.a.vi38(0x28, 0, 0, Rm::Reg(1)),
                    (_, false) => self.a.vi(0xf4, 0, 0, Rm::Reg(1)),
                }
                match op {
                    Smlal | Umlal => self.a.vi(add, 0, 0, self.vplace(rd)),
                    Smlsl | Umlsl => {
                        let d = self.vvalue(rd, 1);
                        self.a.vi(sub, 0, d, Rm::Reg(0));
                    }
                    _ => {}
                }
            }
        }
        self.vput(rd, 0);
        true
    }

    fn v2(&mut self, op: V2, q: bool, scalar: bool, size: u8, rd: u8, rn: u8) -> bool {
        let c = self.consts;
        let s = size as usize;
        let n = self.vvalue(rn, 0);
        let compare = |e: &mut Emit<'_>, greater: bool, a: u8, b: u8| {
            let (map, code) = match (greater, size) {
                (true, 3) => (2, 0x37),
                (true, _) => (1, 0x64 + size),
                (false, 3) => (2, 0x29),
                (false, _) => (1, 0x74 + size),
            };
            e.a.vex(Pp::P66, map, false, false, code, 0, a, Rm::Reg(b), 0);
        };
        match op {
            V2::Not => {
                self.a.vones(1);
                self.a.vi(0xef, 0, n, Rm::Reg(1));
            }
            V2::Rev64 | V2::Rev32 | V2::Rev16 => {
                let table = match (op, size) {
                    (V2::Rev64, 0) => c.rev64_b,
                    (V2::Rev64, 1) => c.rev64_h,
                    (V2::Rev64, _) => {
                        self.a.vpshuf(Pp::P66, 0, Rm::Reg(n), 0xb1);
                        return self.finish(q, rd, 0);
                    }
                    (V2::Rev32, 0) => c.rev32_b,
                    (V2::Rev32, _) => c.rev32_h,
                    _ => c.rev16_b,
                };
                self.a.vi38(0x00, 0, n, Rm::Near(table));
            }
            V2::Cnt | V2::Rbit => {
                let (low, high) = if op == V2::Cnt {
                    (c.bits_of_nibble, c.bits_of_nibble)
                } else {
                    (c.reversed_low, c.reversed_high)
                };
                self.a.vi(0xdb, 1, n, Rm::Near(c.low_nibbles));
                self.a.vshift_imm(0x71, 2, 2, n, 4);
                self.a.vi(0xdb, 2, 2, Rm::Near(c.low_nibbles));
                self.a.vload(4, 0, Rm::Near(low));
                self.a.vi38(0x00, 1, 0, Rm::Reg(1));
                self.a.vload(4, 0, Rm::Near(high));
                self.a.vi38(0x00, 0, 0, Rm::Reg(2));
                self.a.vi(if op == V2::Cnt { 0xfc } else { 0xeb }, 0, 0, Rm::Reg(1));
            }
            V2::Neg => {
                self.a.vzero(1);
                self.a.vi([0xf8, 0xf9, 0xfa, 0xfb][s], 0, 1, Rm::Reg(n));
            }
            V2::Abs if size < 3 => self.a.vi38(0x1c + size, 0, 0, Rm::Reg(n)),
            V2::Cmeq0 | V2::Cmgt0 | V2::Cmlt0 | V2::Cmge0 | V2::Cmle0 => {
                self.a.vmov(2, n);
                self.a.vzero(1);
                match op {
                    V2::Cmeq0 => compare(self, false, 2, 1),
                    V2::Cmgt0 | V2::Cmle0 => compare(self, true, 2, 1),
                    _ => compare(self, true, 1, 2),
                }
                if matches!(op, V2::Cmge0 | V2::Cmle0) {
                    self.a.vones(1);
                    self.a.vi(0xef, 0, 0, Rm::Reg(1));
                }
            }
            V2::Uaddlp | V2::Uadalp if size == 0 => {
                // Bytes without a sign times one, added in pairs.
                self.a.vi38(0x04, 0, n, Rm::Near(c.ones_b));
                if op == V2::Uadalp {
                    self.a.vi(0xfd, 0, 0, self.vplace(rd));
                }
            }
            V2::Uaddlp | V2::Uadalp if size < 3 => {
                let (mask, by, sub) =
                    if size == 1 { (Some(c.low_halves), 16, 0x72) } else { (None, 32, 0x73) };
                match mask {
                    Some(m) => self.a.vi(0xdb, 1, n, Rm::Near(m)),
                    None => {
                        self.a.vshift_imm(0x73, 6, 1, n, 32);
                        self.a.vshift_imm(0x73, 2, 1, 1, 32);
                    }
                }
                self.a.vshift_imm(sub, 2, 0, n, by);
                let add = if size == 1 { 0xfe } else { 0xd4 };
                self.a.vi(add, 0, 0, Rm::Reg(1));
                if op == V2::Uadalp {
                    self.a.vi(add, 0, 0, self.vplace(rd));
                }
            }
            V2::Xtn if !scalar => {
                self.narrow(size, 0, n);
                return self.finish_narrow(q, rd);
            }
            V2::Shll => {
                let mut v = n;
                if q {
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(n), 0xee);
                    v = 0;
                }
                self.a.vi38(0x30 + [0u8, 3, 5][s], 0, 0, Rm::Reg(v));
                self.a.vshift_imm([0x71, 0x72, 0x73][s], 6, 0, 0, 8 << size);
                self.vput(rd, 0);
                return true;
            }
            _ => return false,
        }
        if scalar {
            // Only lanes of 8 bytes have these forms.
            self.a.vlow64(0, 0);
            self.vput(rd, 0);
            return true;
        }
        self.finish(q, rd, 0)
    }

    /// The even lanes of `from` in the low half of `to`, and zeros above.
    fn narrow(&mut self, size: u8, to: u8, from: u8) {
        let c = self.consts;
        match size {
            0 => self.a.vi38(0x00, to, from, Rm::Near(c.even_b)),
            1 => self.a.vi38(0x00, to, from, Rm::Near(c.even_h)),
            _ => self.a.vpshuf(Pp::P66, to, Rm::Reg(from), 0x08),
        }
        self.a.vlow64(to, to);
    }

    /// XMM0 has a result of 64 bits. It becomes the lower half with zeros above, or the upper half beside the old lower one.
    fn finish_narrow(&mut self, q: bool, rd: u8) -> bool {
        if q {
            let old = self.vvalue(rd, 1);
            self.a.vi(0x6c, 0, old, Rm::Reg(0));
        }
        self.vput(rd, 0);
        true
    }

    fn v2fp(&mut self, op: V2Fp, q: bool, scalar: bool, double: bool, rd: u8, rn: u8) -> bool {
        let c = self.consts;
        let narrows = matches!(op, V2Fp::Cvtn | V2Fp::Cvtl | V2Fp::Cvtxn);
        if narrows && self.runtime.default_nan {
            return false;
        }
        if scalar && !matches!(op, V2Fp::FromInt { unsigned: false }) {
            return false;
        }
        let n = self.vvalue(rn, 0);
        self.a.vmov(0, n);
        if !q && !narrows {
            self.a.vlow64(0, 0);
        }
        let round = if double { 0x09 } else { 0x08 };
        let compare = |e: &mut Emit<'_>, a: u8, b: u8, kind: u8| {
            e.a.vfp_imm(0xc2, double, false, 0, a, Rm::Reg(b), kind);
        };
        match op {
            V2Fp::Abs => self.a.vi(0xdb, 0, 0, Rm::Near(if double { c.abs_d } else { c.abs_s })),
            V2Fp::Neg => self.a.vi(0xef, 0, 0, Rm::Near(if double { c.sign_d } else { c.sign_s })),
            V2Fp::Sqrt => self.a.vfp(0x51, double, false, 0, 0, Rm::Reg(0)),
            V2Fp::Rint(r) => match self.vector_rounding(r) {
                Some(mode) => self.a.vi3a(round, 0, 0, Rm::Reg(0), mode),
                None => {
                    self.round_away(double, false, 0);
                }
            },
            V2Fp::RintCurrent { exact } => self.a.vi3a(round, 0, 0, Rm::Reg(0), if exact { 4 } else { 12 }),
            V2Fp::CmEq0 | V2Fp::CmGt0 | V2Fp::CmGe0 | V2Fp::CmLt0 | V2Fp::CmLe0 => {
                self.a.vzero(1);
                match op {
                    V2Fp::CmEq0 => compare(self, 0, 1, 0),
                    V2Fp::CmGt0 => compare(self, 1, 0, 17),
                    V2Fp::CmGe0 => compare(self, 1, 0, 18),
                    V2Fp::CmLt0 => compare(self, 0, 1, 17),
                    _ => compare(self, 0, 1, 18),
                }
            }
            V2Fp::FromInt { unsigned: false } if !double => {
                self.a.vex(Pp::None, 1, false, false, 0x5b, 0, 0, Rm::Reg(0), 0)
            }
            V2Fp::ToInt { round: r, unsigned: false } if !double => {
                // Numbers out of range go to the interpreter, which saturates them.
                let back = self.a.label();
                let slow = self.slow(back);
                self.a.vi(0xdb, 1, 0, Rm::Near(c.abs_s));
                // "Not below", which is also true for a NaN.
                self.a.vfp_imm(0xc2, false, false, 1, 1, Rm::Near(c.two31_s), 21);
                self.a.vi38(0x17, 1, 0, Rm::Reg(1));
                self.a.jcc(Cc::Ne, slow);
                match self.vector_rounding(r) {
                    Some(11) => {}
                    Some(mode) => self.a.vi3a(0x08, 0, 0, Rm::Reg(0), mode),
                    None => {
                        self.round_away(false, false, 0);
                    }
                }
                self.a.vex(Pp::F3, 1, false, false, 0x5b, 0, 0, Rm::Reg(0), 0);
                self.finish(q, rd, 0);
                self.a.bind(back);
                return true;
            }
            V2Fp::Cvtl if double => {
                if q {
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), 0xee);
                }
                self.a.vfp(0x5a, false, false, 0, 0, Rm::Reg(0));
                self.vput(rd, 0);
                return true;
            }
            V2Fp::Cvtl => {
                if q {
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), 0xee);
                }
                self.a.vi38(0x13, 0, 0, Rm::Reg(0));
                self.vput(rd, 0);
                return true;
            }
            V2Fp::Cvtn if double => {
                self.a.vfp(0x5a, true, false, 0, 0, Rm::Reg(0));
                return self.finish_narrow(q, rd);
            }
            _ => return false,
        }
        if scalar {
            self.a.vlow32(0, 0);
            self.vput(rd, 0);
            return true;
        }
        let back = match op {
            V2Fp::Sqrt | V2Fp::Rint(_) | V2Fp::RintCurrent { .. } => self.check_nan(double),
            _ => None,
        };
        self.finish(q, rd, 0);
        if let Some(l) = back {
            self.a.bind(l);
        }
        true
    }

    fn across(&mut self, op: Across, q: bool, size: u8, rd: u8, rn: u8) -> bool {
        let n = self.vvalue(rn, 0);
        match op {
            Across::Addv | Across::Uaddlv if size == 0 => {
                // Sums of eight bytes, and both of them together.
                if q {
                    self.a.vzero(1);
                    self.a.vi(0xf6, 0, n, Rm::Reg(1));
                    self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0xee);
                    self.a.vi(0xd4, 0, 0, Rm::Reg(1));
                } else {
                    self.a.vlow64(0, n);
                    self.a.vzero(1);
                    self.a.vi(0xf6, 0, 0, Rm::Reg(1));
                }
                self.a.vmov_to(false, Rm::Reg(RAX), 0);
                if op == Across::Addv {
                    self.a.movzx(0, RAX, Rm::Reg(RAX));
                }
                self.a.vmov_from(false, 0, Rm::Reg(RAX));
            }
            Across::Addv if size == 2 => {
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(n), 0xee);
                self.a.vi(0xfe, 0, n, Rm::Reg(1));
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0x55);
                self.a.vi(0xfe, 0, 0, Rm::Reg(1));
                self.a.vlow32(0, 0);
            }
            Across::Umaxv | Across::Uminv | Across::Smaxv | Across::Sminv => {
                let code: (u8, u8) = match (op, size) {
                    (Across::Umaxv, 0) => (1, 0xde),
                    (Across::Umaxv, 1) => (2, 0x3e),
                    (Across::Umaxv, _) => (2, 0x3f),
                    (Across::Uminv, 0) => (1, 0xda),
                    (Across::Uminv, 1) => (2, 0x3a),
                    (Across::Uminv, _) => (2, 0x3b),
                    (Across::Smaxv, 0) => (2, 0x3c),
                    (Across::Smaxv, 1) => (1, 0xee),
                    (Across::Smaxv, _) => (2, 0x3d),
                    (_, 0) => (2, 0x38),
                    (_, 1) => (1, 0xea),
                    _ => (2, 0x39),
                };
                let step = |e: &mut Emit<'_>, a: u8| {
                    e.a.vex(Pp::P66, code.0, false, false, code.1, 0, a, Rm::Reg(1), 0);
                };
                if q {
                    self.a.vpshuf(Pp::P66, 1, Rm::Reg(n), 0xee);
                    step(self, n);
                } else {
                    self.a.vmov(0, n);
                }
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0x55);
                step(self, 0);
                if size < 2 {
                    self.a.vshift_imm(0x72, 2, 1, 0, 16);
                    step(self, 0);
                }
                if size == 0 {
                    self.a.vshift_imm(0x71, 2, 1, 0, 8);
                    step(self, 0);
                }
                self.extract(size, Rm::Reg(RAX), 0, 0);
                self.a.vmov_from(false, 0, Rm::Reg(RAX));
            }
            _ => return false,
        }
        self.vput(rd, 0);
        true
    }

    fn shift(&mut self, op: VShift, q: bool, size: u8, rd: u8, rn: u8, by: u8) -> bool {
        use VShift::*;
        let s = size as usize;
        let c = self.consts;
        let n = self.vvalue(rn, 0);
        let whole = 8u8 << size;
        let group = [0x71, 0x71, 0x72, 0x73][s];
        match op {
            Shl => {
                self.a.vshift_imm(group, 6, 0, n, by);
                if size == 0 {
                    // The bits that have come from the byte below.
                    self.mask_bytes(0xff << by);
                }
            }
            Ushr | Usra if by < whole => {
                self.a.vshift_imm(group, 2, 0, n, by);
                if size == 0 {
                    self.mask_bytes(0xff >> by);
                }
                if op == Usra {
                    self.a.vi([0xfc, 0xfd, 0xfe, 0xd4][s], 0, 0, self.vplace(rd));
                }
            }
            Sshr | Ssra => {
                let by = by.min(whole - 1);
                match size {
                    1 | 2 => self.a.vshift_imm(group, 4, 0, n, by),
                    3 => {
                        // The sign fills what a plain shift leaves empty: (x ^ s) - s with s at the new place of the sign.
                        self.a.vshift_imm(0x73, 2, 0, n, by);
                        self.a.vload(4, 1, Rm::Near(c.sign_d));
                        self.a.vshift_imm(0x73, 2, 1, 1, by);
                        self.a.vi(0xef, 0, 0, Rm::Reg(1));
                        self.a.vi(0xfb, 0, 0, Rm::Reg(1));
                    }
                    _ => {
                        self.a.vshift_imm(0x71, 2, 0, n, by);
                        self.mask_bytes(0xff >> by);
                        self.a.mov_imm(RAX, 0x0101_0101 * (0x80u64 >> by));
                        self.a.vmov_from(false, 1, Rm::Reg(RAX));
                        self.a.vi38(0x58, 1, 0, Rm::Reg(1));
                        self.a.vi(0xef, 0, 0, Rm::Reg(1));
                        self.a.vi(0xf8, 0, 0, Rm::Reg(1));
                    }
                }
                if op == Ssra {
                    self.a.vi([0xfc, 0xfd, 0xfe, 0xd4][s], 0, 0, self.vplace(rd));
                }
            }
            Sshll | Ushll => {
                let mut v = n;
                if q {
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(n), 0xee);
                    v = 0;
                }
                let code = if op == Sshll { 0x20 } else { 0x30 };
                self.a.vi38(code + [0u8, 3, 5][s], 0, 0, Rm::Reg(v));
                if by != 0 {
                    self.a.vshift_imm([0x71, 0x72, 0x73][s], 6, 0, 0, by);
                }
                self.vput(rd, 0);
                return true;
            }
            Shrn => {
                self.a.vshift_imm([0x71, 0x72, 0x73][s], 2, 0, n, by);
                self.narrow(size, 0, 0);
                return self.finish_narrow(q, rd);
            }
            _ => return false,
        }
        self.finish(q, rd, 0)
    }

    /// Clears bits in every byte of XMM0.
    fn mask_bytes(&mut self, mask: u32) {
        self.a.mov_imm(RAX, 0x0101_0101 * (mask as u64 & 0xff));
        self.a.vmov_from(false, 1, Rm::Reg(RAX));
        self.a.vi38(0x58, 1, 0, Rm::Reg(1));
        self.a.vi(0xdb, 0, 0, Rm::Reg(1));
    }

    fn permute(&mut self, op: Permute, q: bool, size: u8, rd: u8, rn: u8, rm: u8) -> bool {
        let c = self.consts;
        let s = size as usize;
        let n = self.vvalue(rn, 0);
        let m = self.vvalue(rm, 1);
        match op {
            Permute::Zip1 | Permute::Zip2 => {
                if !q && op == Permute::Zip2 {
                    // The upper half of the 64 bits: interleave all and take the second half.
                    self.a.vi([0x60, 0x61, 0x62, 0x6c][s], 0, n, Rm::Reg(m));
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), 0xee);
                } else {
                    let code =
                        if op == Permute::Zip1 { [0x60, 0x61, 0x62, 0x6c] } else { [0x68, 0x69, 0x6a, 0x6d] };
                    self.a.vi(code[s], 0, n, Rm::Reg(m));
                }
            }
            Permute::Uzp1 | Permute::Uzp2 => {
                let second = op == Permute::Uzp2;
                match size {
                    3 => self.a.vi(if second { 0x6d } else { 0x6c }, 0, n, Rm::Reg(m)),
                    2 if q => {
                        self.a.vex(Pp::None, 1, false, false, 0xc6, 0, n, Rm::Reg(m), 1);
                        self.a.code.push(if second { 0xdd } else { 0x88 });
                    }
                    _ => {
                        if !q {
                            // Both halves side by side are one register of the full width.
                            self.a.vi(0x6c, 0, n, Rm::Reg(m));
                            if size == 2 {
                                self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), if second { 0x0d } else { 0x08 });
                            } else {
                                let t = match (size, second) {
                                    (0, false) => c.even_b,
                                    (0, true) => c.odd_b,
                                    (_, false) => c.even_h,
                                    _ => c.odd_h,
                                };
                                self.a.vi38(0x00, 0, 0, Rm::Near(t));
                            }
                        } else {
                            let t = match (size, second) {
                                (0, false) => c.even_b,
                                (0, true) => c.odd_b,
                                (_, false) => c.even_h,
                                _ => c.odd_h,
                            };
                            self.a.vi38(0x00, 0, n, Rm::Near(t));
                            self.a.vi38(0x00, 1, m, Rm::Near(t));
                            self.a.vi(0x6c, 0, 0, Rm::Reg(1));
                        }
                    }
                }
            }
            Permute::Trn1 | Permute::Trn2 => {
                let second = op == Permute::Trn2;
                match size {
                    3 => self.a.vi(if second { 0x6d } else { 0x6c }, 0, n, Rm::Reg(m)),
                    _ => {
                        // Lanes in pairs: the first of a pair from one register, the second from the other.
                        let (group, by) = [(0x71, 8), (0x72, 16), (0x73, 32)][s];
                        if second {
                            self.a.vshift_imm(group, 2, 0, n, by);
                            self.a.vshift_imm(group, 2, 2, m, by);
                            self.a.vshift_imm(group, 6, 2, 2, by);
                        } else {
                            self.a.vshift_imm(group, 6, 0, n, by);
                            self.a.vshift_imm(group, 2, 0, 0, by);
                            self.a.vshift_imm(group, 6, 2, m, by);
                        }
                        self.a.vi(0xeb, 0, 0, Rm::Reg(2));
                    }
                }
            }
        }
        self.finish(q, rd, 0)
    }
}
