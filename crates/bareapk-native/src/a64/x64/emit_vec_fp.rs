//! Vectors of floating point numbers.

use super::super::inst::*;
use super::asm::*;
use super::emit::Emit;
use super::emit_vec_int::Lanes;

impl Emit<'_> {
    /// True for an operation on all lanes that is one instruction on the host. `from` has the registers of its operands.
    pub(super) fn is_direct(&self, op: V3Fp, rd: u8, from: &[u8]) -> bool {
        !self.runtime.options.default_nan
            && match op {
                V3Fp::Add | V3Fp::Sub | V3Fp::Mul | V3Fp::Div => true,
                // The sum grows in its place.
                V3Fp::Mla | V3Fp::Mls => matches!(self.vplace(rd), Rm::Reg(_)) && !from.contains(&rd),
                _ => false,
            }
    }

    /// Such an operation. A fault comes before the result is written.
    pub(super) fn v3fp_direct(&mut self, op: V3Fp, double: bool, rd: u8, rn: u8, m: Rm) -> bool {
        let n = self.vvalue(rn, 0);
        let d = self.vtarget(rd, 0);
        let code = match op {
            V3Fp::Add => 0x58,
            V3Fp::Sub => 0x5c,
            V3Fp::Mul => 0x59,
            V3Fp::Div => 0x5e,
            V3Fp::Mla => 0xb8,
            _ => 0xbc,
        };
        if matches!(op, V3Fp::Mla | V3Fp::Mls) {
            self.a.vex(Pp::P66, 2, double, false, code, d, n, m, 0);
        } else {
            self.a.vfp(code, double, false, d, n, m);
        }
        self.vput(rd, d);
        true
    }

    /// Floating point on XMM0 and XMM1.
    pub(super) fn v3fp(&mut self, op: V3Fp, q: bool, scalar: bool, double: bool, rd: u8) -> bool {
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
            V3Fp::Div => {
                if !q && !scalar {
                    // Zero divided by zero in the unused half would be a fault, so both halves get the same.
                    self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), 0x44);
                    self.a.vpshuf(Pp::P66, 1, Rm::Reg(1), 0x44);
                }
                self.a.vfp(0x5e, double, scalar, 0, 0, Rm::Reg(1));
            }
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
                return self.v3fp_extreme(matches!(op, V3Fp::Max | V3Fp::MaxNm), q, double, rd);
            }
            V3Fp::Maxp | V3Fp::Minp | V3Fp::MaxNmp | V3Fp::MinNmp => {
                self.pairs(q, double);
                return self.v3fp_extreme(matches!(op, V3Fp::Maxp | V3Fp::MaxNmp), q, double, rd);
            }
            V3Fp::Recps | V3Fp::Rsqrts => {
                let lanes = Lanes { q, scalar, size: 2 + double as u8 };
                return self.estimate_step(op == V3Fp::Rsqrts, lanes, rd);
            }
            V3Fp::Addp if !q => {
                self.pairs(q, double);
                self.a.vfp(0x58, double, false, 0, 0, Rm::Reg(1));
            }
            V3Fp::Addp => {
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

    fn v3fp_extreme(&mut self, max: bool, q: bool, double: bool, rd: u8) -> bool {
        let back = self.a.label();
        let slow = self.slow(back);
        self.extremes(max, double, slow);
        self.finish(q, rd, 0);
        self.a.bind(back);
        true
    }

    /// The larger or the smaller one of each lane of XMM0 and XMM1, in XMM0. A NaN goes to `slow`.
    fn extremes(&mut self, max: bool, double: bool, slow: Label) {
        self.a.vfp_imm(0xc2, double, false, 2, 0, Rm::Reg(1), 3);
        self.a.vi38(0x17, 2, 0, Rm::Reg(2));
        self.a.jcc(Cc::Ne, slow);
        self.both_orders(max, double, false, 0, 1);
    }

    /// The same for two registers without a NaN. Of two zeros the host takes the second one, whatever its sign. So both orders
    /// together have the right one: the larger zero is negative only if both are, the smaller one if any is.
    pub(super) fn both_orders(&mut self, max: bool, double: bool, scalar: bool, n: u8, m: u8) {
        let code = if max { 0x5f } else { 0x5d };
        self.a.vfp(code, double, scalar, 2, n, Rm::Reg(m));
        self.a.vfp(code, double, scalar, 0, m, Rm::Reg(n));
        self.a.vi(if max { 0xdb } else { 0xeb }, 0, 0, Rm::Reg(2));
    }

    /// From the two vectors in XMM0 and XMM1, which are one behind the other: the first lane of each pair in XMM0, and the second
    /// one in XMM1.
    fn pairs(&mut self, q: bool, double: bool) {
        let (mut from, mut with) = (0, 1);
        if !q {
            self.a.vex(Pp::P66, 1, false, false, 0x14, 0, 0, Rm::Reg(1), 0);
            (from, with) = (0, 0);
        }
        if double {
            self.a.vex(Pp::P66, 1, false, false, 0x14, 2, from, Rm::Reg(with), 0);
            self.a.vex(Pp::P66, 1, false, false, 0x15, 1, from, Rm::Reg(with), 0);
        } else {
            for (to, lanes) in [(2, 0x88), (1, 0xdd)] {
                self.a.vex(Pp::None, 1, false, false, 0xc6, to, from, Rm::Reg(with), 1);
                self.a.code.push(lanes);
            }
        }
        self.a.vmov(0, 2);
    }

    /// The largest or the smallest of four numbers.
    pub(super) fn across_extreme(&mut self, max: bool, rd: u8, n: u8) {
        let back = self.a.label();
        let slow = self.slow(back);
        self.a.vpshuf(Pp::P66, 1, Rm::Reg(n), 0xee);
        self.a.vmov(0, n);
        self.extremes(max, false, slow);
        self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0x55);
        self.both_orders(max, false, true, 0, 1);
        self.a.vlow32(0, 0);
        self.vput(rd, 0);
        self.a.bind(back);
    }

    pub(super) fn v2fp(&mut self, op: V2Fp, q: bool, scalar: bool, double: bool, rd: u8, rn: u8) -> bool {
        let c = self.consts;
        let narrows = matches!(op, V2Fp::Cvtn | V2Fp::Cvtl | V2Fp::Cvtxn);
        if narrows && self.runtime.options.default_nan {
            return false;
        }
        if let V2Fp::Recpe | V2Fp::Rsqrte = op {
            return !double && self.estimate(op == V2Fp::Rsqrte, Lanes { q, scalar, size: 2 }, rd, rn);
        }
        if scalar && !matches!(op, V2Fp::FromInt { .. } | V2Fp::ToInt { .. }) {
            return false;
        }
        let n = self.vvalue(rn, 0);
        self.a.vmov(0, n);
        if !narrows {
            self.keep(Lanes { q, scalar, size: 2 + double as u8 }, 0);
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
            V2Fp::FromInt { unsigned: true } if !double => {
                // Both halves of a number are exact, and the sum is rounded once.
                self.a.vi(0xdb, 1, 0, Rm::Near(c.low_halves));
                self.a.vshift_imm(0x72, 2, 0, 0, 16);
                self.a.vex(Pp::None, 1, false, false, 0x5b, 1, 0, Rm::Reg(1), 0);
                self.a.vex(Pp::None, 1, false, false, 0x5b, 0, 0, Rm::Reg(0), 0);
                self.a.vfp(0x59, false, false, 0, 0, Rm::Near(c.two16_s));
                self.a.vfp(0x58, false, false, 0, 0, Rm::Reg(1));
            }
            V2Fp::FromInt { unsigned: false } => {
                let convert = |e: &mut Emit<'_>, to: u8, from: u8| {
                    e.a.vzero(to);
                    e.a.vex(Pp::F2, 1, true, false, 0x2a, to, to, Rm::Reg(from), 0);
                };
                self.a.vmov_to(true, Rm::Reg(RAX), 0);
                if q {
                    self.extract(3, Rm::Reg(RDX), 0, 1);
                    convert(self, 1, RDX);
                }
                convert(self, 0, RAX);
                if q {
                    self.a.vi(0x6c, 0, 0, Rm::Reg(1));
                }
            }
            V2Fp::ToInt { round: r, unsigned } if !double => {
                // Numbers out of range go to the interpreter, which saturates them.
                let back = self.a.label();
                let slow = self.slow(back);
                self.a.vi(0xdb, 1, 0, Rm::Near(c.abs_s));
                // "Not below", which is also true for a NaN.
                self.a.vfp_imm(0xc2, false, false, 1, 1, Rm::Near(c.two31_s), 21);
                if unsigned {
                    // And so do numbers with a sign.
                    self.a.vshift_imm(0x72, 4, 2, 0, 31);
                    self.a.vi(0xeb, 1, 1, Rm::Reg(2));
                }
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
            V2Fp::ToInt { round: r, unsigned: false } => {
                let back = self.a.label();
                let slow = self.slow(back);
                self.a.vi(0xdb, 1, 0, Rm::Near(c.abs_d));
                self.a.vfp_imm(0xc2, true, false, 1, 1, Rm::Near(c.two63_d), 21);
                self.a.vi38(0x17, 1, 0, Rm::Reg(1));
                self.a.jcc(Cc::Ne, slow);
                match self.vector_rounding(r) {
                    Some(11) => {}
                    Some(mode) => self.a.vi3a(0x09, 0, 0, Rm::Reg(0), mode),
                    None => {
                        self.round_away(true, false, 0);
                    }
                }
                self.a.vpshuf(Pp::P66, 1, Rm::Reg(0), 0xee);
                for (r, x) in [(RAX, 0), (RDX, 1)] {
                    self.a.vex(Pp::F2, 1, true, false, 0x2c, r, 0, Rm::Reg(x), 0);
                    self.a.vmov_from(true, x, Rm::Reg(r));
                }
                self.a.vi(0x6c, 0, 0, Rm::Reg(1));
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
}
