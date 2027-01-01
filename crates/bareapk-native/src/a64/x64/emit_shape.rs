//! Vector instructions that move lanes or bits: sums over lanes, shifts by a constant, permutations.

use super::super::inst::*;
use super::asm::*;
use super::emit::Emit;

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

    pub(super) fn shift(&mut self, op: VShift, q: bool, size: u8, rd: u8, rn: u8, by: u8) -> bool {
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
