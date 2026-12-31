use crate::error::{Error, Result};
use crate::reader::Reader;

/// The code of one method.
#[derive(Clone, Copy, Debug)]
pub struct Code<'a> {
    data: &'a [u8],
    pub registers: u16,
    /// The last registers get the arguments.
    pub ins: u16,
    pub outs: u16,
    pub debug_info_off: u32,
    pub insns: &'a [u16],
    tries: &'a [u8],
    handlers: usize,
}

/// A range of code with handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Try {
    pub start: u32,
    pub count: u16,
    pub handler_off: u16,
}

/// A handler. No type means that it catches everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Catch {
    pub ty: Option<u32>,
    pub address: u32,
}

impl<'a> Code<'a> {
    pub(crate) fn read(data: &'a [u8], off: u32) -> Result<Self> {
        if off == 0 || !off.is_multiple_of(4) {
            return Err(Error::Invalid { what: "place of a method's code", offset: off as usize });
        }
        let mut r = Reader::new(data, off as usize, "code");
        let (registers, ins, outs, tries_size) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
        let debug_info_off = r.u32()?;
        let size = r.u32()? as usize;
        if ins > registers {
            return Err(Error::Invalid { what: "number of argument registers", offset: off as usize });
        }
        let bytes = r.bytes(size.checked_mul(2).ok_or_else(|| r.truncated())?)?;
        let insns = bytemuck::try_cast_slice(bytes).map_err(|_| Error::Alignment)?;
        let mut tries: &[u8] = &[];
        if tries_size != 0 {
            if size % 2 != 0 {
                r.u16()?;
            }
            tries = r.bytes(usize::from(tries_size) * 8)?;
        }
        Ok(Code { data, registers, ins, outs, debug_info_off, insns, tries, handlers: r.pos() })
    }

    pub fn tries(&self) -> impl ExactSizeIterator<Item = Try> + use<'a> {
        self.tries.as_chunks::<8>().0.iter().map(|b| Try {
            start: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            count: u16::from_le_bytes([b[4], b[5]]),
            handler_off: u16::from_le_bytes([b[6], b[7]]),
        })
    }

    /// The handlers of a range, in the order in which they are asked.
    pub fn catches(&self, t: &Try) -> Result<Catches<'a>> {
        let mut r = Reader::new(self.data, self.handlers + usize::from(t.handler_off), "exception handlers");
        let size = r.sleb()?;
        Ok(Catches { r, typed: size.unsigned_abs(), all: size <= 0 })
    }

    /// Where the whole item ends, with its handlers.
    pub(crate) fn item_end(&self) -> Result<usize> {
        let mut r = Reader::new(self.data, self.handlers, "exception handlers");
        if !self.tries.is_empty() {
            for _ in 0..r.uleb()? {
                let size = r.sleb()?;
                for _ in 0..size.unsigned_abs() {
                    r.uleb()?;
                    r.uleb()?;
                }
                if size <= 0 {
                    r.uleb()?;
                }
            }
        }
        Ok(r.pos())
    }

    /// The handlers for an exception at `pc`.
    pub fn catches_at(&self, pc: u32) -> Result<Option<Catches<'a>>> {
        match self.tries().find(|t| pc >= t.start && pc - t.start < u32::from(t.count)) {
            Some(t) => self.catches(&t).map(Some),
            None => Ok(None),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Catches<'a> {
    r: Reader<'a>,
    typed: u32,
    all: bool,
}

impl Iterator for Catches<'_> {
    type Item = Result<Catch>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.typed > 0 {
            self.typed -= 1;
            let one = (|| Ok(Catch { ty: Some(self.r.uleb()?), address: self.r.uleb()? }))();
            if one.is_err() {
                (self.typed, self.all) = (0, false);
            }
            return Some(one);
        }
        if std::mem::take(&mut self.all) {
            return Some(self.r.uleb().map(|address| Catch { ty: None, address }));
        }
        None
    }
}
