//! Vector instructions that move lanes or bits: sums over lanes, shifts by a constant, permutations.

use super::super::inst::*;
use super::asm::*;
use super::emit::Emit;
use super::emit_vec_int::{Lanes, Range, extreme, plus};

impl Emit<'_> {
    pub(super) fn across(&mut self, op: Across, q: bool, size: u8, rd: u8, rn: u8) -> bool {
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
            Across::FmaxNmv | Across::Fmaxv | Across::FminNmv | Across::Fminv if size == 2 => {
                self.across_extreme(matches!(op, Across::FmaxNmv | Across::Fmaxv), rd, n);
                return true;
            }
            Across::Uaddlv if size == 1 => {
                // Both halves of each group of 4 bytes, and then the groups.
                self.a.vi(0xdb, 1, n, Rm::Near(self.consts.low_halves));
                self.a.vshift_imm(0x72, 2, 0, n, 16);
                self.a.vi(0xfe, 0, 0, Rm::Reg(1));
                if q {
                    self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0xee);
                    self.a.vi(0xfe, 0, 0, Rm::Reg(1));
                }
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0x55);
                self.a.vi(0xfe, 0, 0, Rm::Reg(1));
                self.a.vlow32(0, 0);
            }
            Across::Umaxv | Across::Uminv | Across::Smaxv | Across::Sminv | Across::Addv => {
                let code = match op {
                    Across::Addv => (1, plus(size)),
                    _ => extreme(
                        matches!(op, Across::Umaxv | Across::Smaxv),
                        matches!(op, Across::Smaxv | Across::Sminv),
                        size,
                    ),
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

    pub(super) fn shift(&mut self, op: VShift, lanes: Lanes, rd: u8, rn: u8, by: u8) -> bool {
        use VShift::*;
        let (q, size) = (lanes.q && !lanes.scalar, lanes.size);
        let s = size as usize;
        match op {
            Shl => {
                let n = self.vvalue(rn, 0);
                let group = [0x71, 0x71, 0x72, 0x73][s];
                self.a.vshift_imm(group, 6, 0, n, by);
                if size == 0 {
                    // The bits that have come from the byte below.
                    self.mask_bytes((0xff << by) as u8);
                }
            }
            Ushr | Usra | Urshr | Ursra | Sshr | Ssra | Srshr | Srsra => {
                let signed = matches!(op, Sshr | Ssra | Srshr | Srsra);
                let rounds = matches!(op, Urshr | Ursra | Srshr | Srsra);
                self.shift_right(signed, rounds, size, rn, by);
                if matches!(op, Usra | Ursra | Ssra | Srsra) {
                    self.a.vi(plus(size), 0, 0, self.vplace(rd));
                }
            }
            Sli | Sri => self.shift_insert(op == Sli, size, rd, rn, by),
            Sshll | Ushll => {
                let n = self.vvalue(rn, 0);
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
            Shrn | Rshrn => {
                self.shift_right(false, op == Rshrn, size + 1, rn, by);
                self.narrow(size, 0, 0);
                return self.finish_narrow(q, rd);
            }
            Sqshrn | Sqrshrn | Uqshrn | Uqrshrn | Sqshrun | Sqrshrun => {
                let range = match op {
                    Sqshrn | Sqrshrn => Range::Signed,
                    Uqshrn | Uqrshrn => Range::Unsigned,
                    _ => Range::Positive,
                };
                let rounds = matches!(op, Sqrshrn | Uqrshrn | Sqrshrun);
                self.shift_right(range != Range::Unsigned, rounds, size + 1, rn, by);
                self.narrow_within(range, lanes, 0);
                return self.finish_narrow(q, rd);
            }
            _ => return false,
        }
        self.finish(q, rd, 0)
    }

    /// Shifts lanes to the right by a constant into XMM0, and rounds or cuts.
    fn shift_right(&mut self, signed: bool, rounds: bool, size: u8, rn: u8, by: u8) {
        let c = self.consts;
        let n = self.vvalue(rn, 0);
        let whole = 8u8 << size;
        let group = [0x71, 0x71, 0x72, 0x73][size as usize];
        let most = if signed { by.min(whole - 1) } else { by };
        match size {
            1 | 2 if signed => self.a.vshift_imm(group, 4, 0, n, most),
            0 if by == whole && !signed => self.a.vzero(0),
            _ => self.a.vshift_imm(group, 2, 0, n, most),
        }
        if size == 0 && most < whole {
            self.mask_bytes(0xff >> most);
        }
        if signed && matches!(size, 0 | 3) {
            // The sign fills what a plain shift leaves empty: (x ^ s) - s with s at the new place of the sign.
            if size == 3 {
                self.a.vload(4, 1, Rm::Near(c.sign_d));
                self.a.vshift_imm(0x73, 2, 1, 1, most);
            } else {
                self.every_byte(1, 0x80 >> most);
            }
            self.a.vi(0xef, 0, 0, Rm::Reg(1));
            self.a.vi(0xf8 + size, 0, 0, Rm::Reg(1));
        }
        if rounds {
            // The last bit that has gone out.
            if size == 0 {
                self.every_byte(1, 1 << (by - 1));
                self.a.vi(0xdb, 1, 1, self.vplace(rn));
                self.a.vi(0xda, 1, 1, Rm::Near(c.ones_b));
            } else {
                let n = self.vvalue(rn, 1);
                self.a.vshift_imm(group, 6, 1, n, whole - by);
                self.a.vshift_imm(group, 2, 1, 1, whole - 1);
            }
            self.a.vi(plus(size), 0, 0, Rm::Reg(1));
        }
    }

    /// Shifts by a constant that leave the bits of the target which the shift would fill with zeros.
    fn shift_insert(&mut self, left: bool, size: u8, rd: u8, rn: u8, by: u8) {
        let whole = 8u8 << size;
        let group = [0x71, 0x71, 0x72, 0x73][size as usize];
        let n = self.vvalue(rn, 0);
        let (there, back) = if left { (6, 2) } else { (2, 6) };
        if size == 0 {
            let moved = (if left { 0xff << by } else { 0xff >> by }) as u8;
            if by == whole {
                self.a.vzero(0);
            } else {
                self.a.vshift_imm(group, there, 0, n, by);
            }
            self.every_byte(1, moved);
            self.a.vi(0xdb, 0, 0, Rm::Reg(1));
            self.a.vi(0xdf, 1, 1, self.vplace(rd));
        } else {
            self.a.vshift_imm(group, there, 0, n, by);
            let d = self.vvalue(rd, 1);
            self.a.vshift_imm(group, there, 1, d, whole - by);
            self.a.vshift_imm(group, back, 1, 1, whole - by);
        }
        self.a.vi(0xeb, 0, 0, Rm::Reg(1));
    }

    /// Clears bits in every byte of XMM0.
    fn mask_bytes(&mut self, mask: u8) {
        self.every_byte(1, mask);
        self.a.vi(0xdb, 0, 0, Rm::Reg(1));
    }

    /// Fills `to` with one byte. Uses RAX.
    fn every_byte(&mut self, to: u8, byte: u8) {
        self.a.mov_imm(RAX, 0x0101_0101 * byte as u64);
        self.a.vmov_from(false, to, Rm::Reg(RAX));
        self.a.vi38(0x58, to, 0, Rm::Reg(to));
    }

    pub(super) fn permute(&mut self, op: Permute, q: bool, size: u8, rd: u8, rn: u8, rm: u8) -> bool {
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
