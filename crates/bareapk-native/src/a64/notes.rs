//! What a fault in translated code needs to know: for each instruction of the guest that can have one, its address and where
//! the state of the guest is.
//!
//! An app can have more than a million translated instructions, so each one takes few bytes. It says only how it differs from
//! the one before. Addresses count from the entry of the region, so a file can have the same bytes.

use super::inst::Inst;

/// Where the state is when an instruction begins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// Where its code begins, counted from the code of the region.
    pub at: u32,
    pub pc: u64,
    /// Two numbers whose meaning belongs to the kind of host. The first one is below 4.
    pub kind: u8,
    pub set: u64,
}

/// How the address differs: not at all, by the length of an instruction, or in another way.
const SAME_PC: u8 = 0;
const LONG: u8 = 1;
const SHORT: u8 = 2;
const OTHER_PC: u8 = 3;
/// How the second number differs: not at all, in one bit, it is zero, or in another way.
const SAME_SET: u8 = 0;
const ONE_BIT: u8 = 1;
const ZERO: u8 = 2;
const OTHER_SET: u8 = 3;

/// True for an instruction that can stop translated code with a fault.
pub fn can_fault(i: &Inst) -> bool {
    !matches!(
        i,
        Inst::AddImm { .. }
            | Inst::AddReg { .. }
            | Inst::AddExt { .. }
            | Inst::AddCarry { .. }
            | Inst::LogicImm { .. }
            | Inst::LogicReg { .. }
            | Inst::MoveWide { .. }
            | Inst::Adr { .. }
            | Inst::Bitfield { .. }
            | Inst::Extract { .. }
            | Inst::Select { .. }
            | Inst::CondCompare { .. }
            | Inst::Data1 { .. }
            | Inst::Data3 { .. }
            | Inst::B { .. }
            | Inst::BCond { .. }
            | Inst::Cbz { .. }
            | Inst::Tbz { .. }
            | Inst::Nop
    )
}

/// Writes notes: numbers of the host first, and then places in the order of their code.
pub struct Writer {
    bytes: Vec<u8>,
    last: Place,
}

impl Writer {
    pub fn new(entry: u64) -> Writer {
        Writer { bytes: vec![], last: Place { pc: entry, ..Place::default() } }
    }

    /// Seven bits in each byte, the lowest first.
    pub fn number(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.bytes.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.bytes.push(v as u8);
    }

    pub fn place(&mut self, p: Place) {
        let last = std::mem::replace(&mut self.last, p);
        let distance = p.pc.wrapping_sub(last.pc) as i64;
        let pc = match distance {
            0 => SAME_PC,
            4 => LONG,
            2 => SHORT,
            _ => OTHER_PC,
        };
        let changed = p.set ^ last.set;
        let set = match changed {
            0 => SAME_SET,
            _ if p.set == 0 => ZERO,
            _ if changed.is_power_of_two() => ONE_BIT,
            _ => OTHER_SET,
        };
        self.bytes.push(p.kind & 3 | pc << 2 | set << 4);
        self.number(p.at.wrapping_sub(last.at) as u64);
        if pc == OTHER_PC {
            // The sign goes into the lowest bit, so that small distances have few bytes in both directions.
            self.number((distance << 1 ^ distance >> 63) as u64);
        }
        match set {
            ONE_BIT => self.bytes.push(changed.trailing_zeros() as u8),
            OTHER_SET => self.number(changed),
            _ => {}
        }
    }

    pub fn finish(self) -> Box<[u8]> {
        self.bytes.into_boxed_slice()
    }
}

/// Reads notes. Every function gives `None` where they are wrong.
pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    pub fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    pub fn number(&mut self) -> Option<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= (b as u64 & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }

    fn next(&mut self, last: &Place) -> Option<Place> {
        let how = self.byte()?;
        let at = last.at.checked_add(self.number()?.try_into().ok()?)?;
        let distance = match how >> 2 & 3 {
            SAME_PC => 0,
            LONG => 4,
            SHORT => 2,
            _ => {
                let v = self.number()?;
                v >> 1 ^ (v & 1).wrapping_neg()
            }
        };
        let changed = match how >> 4 & 3 {
            SAME_SET => 0,
            ZERO => last.set,
            ONE_BIT => 1u64.checked_shl(self.byte()?.into())?,
            _ => self.number()?,
        };
        Some(Place { at, pc: last.pc.wrapping_add(distance), kind: how & 3, set: last.set ^ changed })
    }

    /// The place with the code at `at`: the last one that does not begin behind it. The numbers of the host are read already.
    pub fn find(&mut self, entry: u64, at: u32) -> Option<Place> {
        let mut last = Place { pc: entry, ..Place::default() };
        let mut found = None;
        while !self.0.is_empty() {
            last = self.next(&last)?;
            if last.at > at {
                break;
            }
            found = Some(last);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: u64 = 0x7f12_3456_7000;

    fn places() -> Vec<Place> {
        let place =
            |at, distance: i64, kind, set| Place { at, pc: ENTRY.wrapping_add_signed(distance), kind, set };
        vec![
            place(0, 0, 3, 0),
            place(0, 4, 3, 0),
            place(7, 6, 0, 1 << 63),
            place(300, 6, 1, 1 << 63 | 5),
            place(300, -0x12_3456, 2, 0),
            place(0x12_3456, 0x7fff_ffff, 3, u64::MAX),
            place(0x12_3457, 2, 3, u64::MAX >> 1),
        ]
    }

    fn notes() -> Box<[u8]> {
        let mut w = Writer::new(ENTRY);
        w.number(u64::MAX);
        places().into_iter().for_each(|p| w.place(p));
        w.finish()
    }

    #[test]
    fn places_are_found() {
        let (bytes, all) = (notes(), places());
        for at in all.iter().flat_map(|p| [p.at, p.at + 1]).chain([u32::MAX]) {
            let mut r = Reader(&bytes);
            assert_eq!(r.number(), Some(u64::MAX));
            assert_eq!(r.find(ENTRY, at).as_ref(), all.iter().rfind(|p| p.at <= at), "at {at}");
        }
        assert_eq!(Reader(&[]).find(ENTRY, 0), None);
    }

    #[test]
    fn wrong_notes_are_no_notes() {
        let bytes = notes();
        for len in 0..bytes.len() {
            let mut r = Reader(&bytes[..len]);
            let _ = r.number().and_then(|_| r.find(ENTRY, u32::MAX));
        }
        for wrong in [&[0xff; 40][..], &[0x10, 0, 64]] {
            assert_eq!(Reader(wrong).find(ENTRY, u32::MAX), None);
        }
    }
}
