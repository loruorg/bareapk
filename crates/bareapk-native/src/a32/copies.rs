//! Numbers of the floating point unit that also stand alone in a register of arm64.
//!
//! Two or four of its registers share one of arm64. When each result only goes to its place there, every operation waits for
//! the one before it that wrote to the same register, and takes its operands out again. So a result stays in a register of its
//! own too, and the next operations in the same run read it there. The state of the guest is always complete without them.

use std::ops::Range;

/// The first of the registers for this, and how many there are. The expansions use those before it.
const FIRST: u8 = 24;
const COUNT: usize = 8;

/// `Dn` or `Sn`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Number {
    pub wide: bool,
    pub n: u8,
}

impl Number {
    /// Its place, counted in registers of 32 bits.
    fn quarters(self) -> Range<u8> {
        if self.wide { 2 * self.n..2 * self.n + 2 } else { self.n..self.n + 1 }
    }
}

#[derive(Default)]
pub(super) struct Copies {
    all: [Option<Number>; COUNT],
    /// The register that is given away next.
    next: usize,
}

impl Copies {
    /// The register with the number alone.
    pub fn find(&self, number: Number) -> Option<u8> {
        self.all.iter().position(|c| *c == Some(number)).map(|k| FIRST + k as u8)
    }

    /// A register for a new value of a number, and only the next instruction may write it. That can still read all others.
    pub fn take(&mut self, number: Number) -> u8 {
        let old = self.all.iter().position(|c| *c == Some(number));
        let k = old.or_else(|| self.all.iter().position(Option::is_none)).unwrap_or_else(|| {
            self.next = (self.next + 1) % COUNT;
            self.next
        });
        self.all[k] = None;
        FIRST + k as u8
    }

    /// The register from [`take`](Self::take) has the number now.
    pub fn note(&mut self, r: u8, number: Number) {
        self.forget(number.quarters());
        if let Some(c) = r.checked_sub(FIRST).and_then(|k| self.all.get_mut(k as usize)) {
            *c = Some(number);
        }
    }

    /// Registers of 32 bits have got other values.
    pub fn forget(&mut self, quarters: Range<u8>) {
        let is_hit = |c: Number| c.quarters().start < quarters.end && quarters.start < c.quarters().end;
        self.all.iter_mut().filter(|c| c.is_some_and(is_hit)).for_each(|c| *c = None);
    }

    pub fn forget_all(&mut self) {
        self.all = [None; COUNT];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_value_replaces_all_that_share_its_place() {
        let (s2, s3, d1) =
            (Number { wide: false, n: 2 }, Number { wide: false, n: 3 }, Number { wide: true, n: 1 });
        let mut c = Copies::default();
        for number in [s2, s3] {
            let r = c.take(number);
            c.note(r, number);
        }
        assert!(c.find(s2).is_some() && c.find(s2) != c.find(s3));
        let r = c.take(d1);
        c.note(r, d1);
        assert_eq!((c.find(s2), c.find(s3), c.find(d1)), (None, None, Some(r)));
        // Of a wide number, half is not the whole.
        c.forget(3..4);
        assert_eq!(c.find(d1), None);
        // The value of a number stays in the same register, and the oldest one goes when all are full.
        for n in 0..COUNT as u8 {
            let number = Number { wide: false, n };
            let r = c.take(number);
            c.note(r, number);
            assert_eq!(c.take(number), r);
            c.note(r, number);
        }
        let other = Number { wide: true, n: 20 };
        let r = c.take(other);
        c.note(r, other);
        assert_eq!(
            (0..COUNT as u8).filter(|n| c.find(Number { wide: false, n: *n }).is_some()).count(),
            COUNT - 1
        );
    }
}
