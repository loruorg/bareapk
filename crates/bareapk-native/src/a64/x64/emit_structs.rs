//! Loads and stores of structures with 2 to 4 members, whose lanes belong to one register for each member.
//!
//! Only XMM0 to XMM2 are free, so a row of memory is read again when more than one pair of results needs it. An instruction
//! that stops in the middle starts again, and its address has not changed by then.

use super::asm::*;
use super::emit::Emit;

/// The host's instructions that mix the lanes of two registers, by the size of a lane: the low halves, and the high ones.
const LOW: [u8; 4] = [0x60, 0x61, 0x62, 0x6c];
const HIGH: [u8; 4] = [0x68, 0x69, 0x6a, 0x6d];

/// One instruction on registers from `rt` on, at the address in `base`.
#[derive(Clone, Copy)]
pub(super) struct Structures {
    pub q: bool,
    pub size: u8,
    pub rt: u8,
    pub base: u8,
}

impl Structures {
    fn register(self, member: u8) -> u8 {
        (self.rt + member) & 31
    }

    /// 16 bytes of memory.
    fn row(self, k: u8) -> Rm {
        Rm::Mem(self.base, None, 16 * k as i32)
    }

    /// How many lanes a row has.
    fn lanes(self) -> usize {
        16 >> self.size
    }

    /// The size of row `k` as the log2 of its bytes, when there are 3 members. The last one can be half a row.
    fn extent(self, k: u8) -> u8 {
        if !self.q && k == 1 { 3 } else { 4 }
    }

    /// Which lanes of row `k` belong to a member, when there are 3: those whose number divided by 3 leaves this.
    fn rest(self, k: u8, member: u8) -> usize {
        (member as usize + 2 * self.lanes() * k as usize) % 3
    }

    /// The same as the constant of `vpblendw`, for lanes of 2 and 4 bytes.
    fn blend(self, k: u8, member: u8) -> u8 {
        let words = 1usize << (self.size - 1);
        (0..8).filter(|w| w / words % 3 == self.rest(k, member)).fold(0, |all, w| all | 1 << w)
    }
}

impl Emit<'_> {
    pub(super) fn structures(&mut self, s: Structures, load: bool, members: u8) {
        match (load, members) {
            (true, 2) => self.load_two(s),
            (true, 3) => self.load_three(s),
            (true, _) => self.load_four(s),
            (false, 2) => self.store_two(s),
            (false, 3) => self.store_three(s),
            (false, _) => self.store_four(s),
        }
    }

    /// Both halves of XMM0 to registers of 64 bits.
    fn put_halves(&mut self, first: u8, second: u8) {
        self.a.vlow64(1, 0);
        self.vput(first, 1);
        self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), 0xee);
        self.a.vlow64(0, 0);
        self.vput(second, 0);
    }

    fn load_two(&mut self, s: Structures) {
        let c = self.consts;
        // The lanes of the first member to the low half, and those of the second to the high one.
        let split = |e: &mut Emit<'_>, r: u8| {
            e.a.vload(4, r, s.row(r));
            match s.size {
                0 => e.a.vi38(0x00, r, r, Rm::Near(c.split_b)),
                1 => e.a.vi38(0x00, r, r, Rm::Near(c.split_h)),
                2 => e.a.vpshuf(Pp::P66, r, Rm::Reg(r), 0xd8),
                _ => {}
            }
        };
        split(self, 0);
        if !s.q {
            return self.put_halves(s.register(0), s.register(1));
        }
        split(self, 1);
        self.a.vi(0x6c, 2, 0, Rm::Reg(1));
        self.a.vi(0x6d, 0, 0, Rm::Reg(1));
        self.vput(s.register(0), 2);
        self.vput(s.register(1), 0);
    }

    fn store_two(&mut self, s: Structures) {
        let a = self.vvalue(s.register(0), 0);
        let b = self.vplace(s.register(1));
        self.a.vi(LOW[s.size as usize], 2, a, b);
        self.a.vstore(4, s.row(0), 2);
        if s.q {
            self.a.vi(HIGH[s.size as usize], 2, a, b);
            self.a.vstore(4, s.row(1), 2);
        }
    }

    fn load_four(&mut self, s: Structures) {
        let c = self.consts;
        if s.size == 3 {
            for k in [0, 1] {
                self.a.vload(4, 0, s.row(k));
                self.a.vload(4, 1, s.row(k + 2));
                self.a.vi(0x6c, 2, 0, Rm::Reg(1));
                self.a.vi(0x6d, 0, 0, Rm::Reg(1));
                self.vput(s.register(2 * k), 2);
                self.vput(s.register(2 * k + 1), 0);
            }
            return;
        }
        // Four bytes of each member side by side, and then the rows and the columns of 4 x 4 change places.
        let gather = |e: &mut Emit<'_>, r: u8, k: u8| {
            e.a.vload(4, r, s.row(k));
            match s.size {
                0 => e.a.vi38(0x00, r, r, Rm::Near(c.fourth_b)),
                1 => e.a.vi38(0x00, r, r, Rm::Near(c.fourth_h)),
                _ => {}
            }
        };
        for (k, mix) in [(0, LOW[2]), (1, HIGH[2])] {
            let (first, second) = (s.register(2 * k), s.register(2 * k + 1));
            gather(self, 0, 0);
            gather(self, 1, 1);
            self.a.vi(mix, 0, 0, Rm::Reg(1));
            if !s.q {
                self.put_halves(first, second);
                continue;
            }
            gather(self, 1, 2);
            gather(self, 2, 3);
            self.a.vi(mix, 1, 1, Rm::Reg(2));
            self.a.vi(0x6c, 2, 0, Rm::Reg(1));
            self.a.vi(0x6d, 0, 0, Rm::Reg(1));
            self.vput(first, 2);
            self.vput(second, 0);
        }
    }

    fn store_four(&mut self, s: Structures) {
        let size = s.size as usize;
        for (half, mix) in [(0, LOW), (1, HIGH)] {
            if half == 1 && !s.q {
                break;
            }
            let a = self.vvalue(s.register(0), 0);
            self.a.vi(mix[size], 0, a, self.vplace(s.register(1)));
            let b = self.vvalue(s.register(2), 1);
            self.a.vi(mix[size], 1, b, self.vplace(s.register(3)));
            if size == 3 {
                self.a.vstore(4, s.row(2 * half), 0);
                self.a.vstore(4, s.row(2 * half + 1), 1);
                continue;
            }
            self.a.vi(LOW[size + 1], 2, 0, Rm::Reg(1));
            self.a.vstore(4, s.row(2 * half), 2);
            self.a.vi(HIGH[size + 1], 0, 0, Rm::Reg(1));
            self.a.vstore(4, s.row(2 * half + 1), 0);
        }
    }

    /// The lanes of a member lie at other places in each row, so all of them fit into one register, and then into order.
    fn load_three(&mut self, s: Structures) {
        let c = self.consts;
        if s.size == 3 {
            // a0 b0, a1 in the middle of c0 a1, and so on.
            let join = |e: &mut Emit<'_>, member: u8, rows: [u8; 2], turns: bool| {
                e.a.vload(4, 0, s.row(rows[0]));
                e.a.vload(4, 1, s.row(rows[1]));
                if turns {
                    e.a.vi3a(0x0f, 0, 1, Rm::Reg(0), 8);
                } else {
                    e.a.vi3a(0x0e, 0, 0, Rm::Reg(1), 0xf0);
                }
                e.vput(s.register(member), 0);
            };
            join(self, 0, [0, 1], false);
            join(self, 1, [0, 2], true);
            return join(self, 2, [1, 2], false);
        }
        let thirds = [c.third_0, c.third_1, c.third_2];
        for member in 0..3 {
            for k in 0..if s.q { 3 } else { 2 } {
                let r = (k != 0) as u8;
                self.a.vload(s.extent(k), r, s.row(k));
                self.join_third(s, k, member, r, &thirds);
            }
            let m = member as usize;
            match s.size {
                0 => self.a.vi38(0x00, 0, 0, Rm::Near([c.take_b0, c.take_b1, c.take_b2][m])),
                1 => self.a.vi38(0x00, 0, 0, Rm::Near([c.take_h0, c.take_h1, c.take_h2][m])),
                // Lanes 0 3 2 1, 1 0 3 2 and 2 1 0 3.
                _ => self.a.vpshuf(Pp::P66, 0, Rm::Reg(0), [0x6c, 0xb1, 0xc6][m]),
            }
            self.finish(s.q, s.register(member), 0);
        }
    }

    fn store_three(&mut self, s: Structures) {
        let c = self.consts;
        if s.size == 3 {
            let (a, b, c) = (s.register(0), s.register(1), s.register(2));
            let x = self.vvalue(a, 0);
            self.a.vi(0x6c, 2, x, self.vplace(b));
            self.a.vstore(4, s.row(0), 2);
            let z = self.vvalue(c, 1);
            self.a.vi3a(0x0e, 2, z, self.vplace(a), 0xf0);
            self.a.vstore(4, s.row(1), 2);
            let y = self.vvalue(b, 0);
            self.a.vi(0x6d, 2, y, self.vplace(c));
            return self.a.vstore(4, s.row(2), 2);
        }
        let thirds = [c.third_0, c.third_1, c.third_2];
        for k in 0..if s.q { 3 } else { 2 } {
            for member in 0..3 {
                let r = (member != 0) as u8;
                let v = self.vvalue(s.register(member), r);
                let m = member as usize;
                // Each lane to its place in a row, which is the same in all rows.
                match s.size {
                    0 => self.a.vi38(0x00, r, v, Rm::Near([c.give_b0, c.give_b1, c.give_b2][m])),
                    1 => self.a.vi38(0x00, r, v, Rm::Near([c.give_h0, c.give_h1, c.give_h2][m])),
                    _ => self.a.vpshuf(Pp::P66, r, Rm::Reg(v), [0x6c, 0xb1, 0xc6][m]),
                }
                self.join_third(s, k, member, r, &thirds);
            }
            self.a.vstore(s.extent(k), s.row(k), 0);
        }
    }

    /// Keeps the lanes of a member that row `k` has. The first register is XMM0, and the others join it.
    fn join_third(&mut self, s: Structures, k: u8, member: u8, r: u8, thirds: &[u64; 3]) {
        if s.size == 0 {
            self.a.vi(0xdb, r, r, Rm::Near(thirds[s.rest(k, member)]));
            if r != 0 {
                self.a.vi(0xeb, 0, 0, Rm::Reg(r));
            }
        } else if r != 0 {
            self.a.vi3a(0x0e, 0, 0, Rm::Reg(r), s.blend(k, member));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_lane_of_a_row_has_one_member() {
        for size in 1..3 {
            let s = Structures { q: true, size, rt: 0, base: 0 };
            for k in 0..3 {
                let all: Vec<u8> = (0..3).map(|member| s.blend(k, member)).collect();
                assert_eq!(all.iter().fold(0, |sum, b| sum + *b as u32), 255, "row {k} has {all:x?}");
            }
        }
    }
}
