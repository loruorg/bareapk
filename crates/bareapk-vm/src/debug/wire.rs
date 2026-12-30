//! Packets of the Java Debug Wire Protocol: numbers have the highest byte first, texts have their length in front.

use std::io::{self, Read, Write};

/// What both sides send first.
pub(super) const HANDSHAKE: &[u8; 14] = b"JDWP-Handshake";
const HEAD: usize = 11;
/// The longest packet that somebody may send. Commands are short, apart from new values of arrays.
const LONGEST: usize = 64 << 20;
const REPLY: u8 = 0x80;

/// Why a command has no answer. The numbers are those of the protocol.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u16)]
pub(super) enum Fault {
    InvalidThread = 10,
    ThreadNotSuspended = 13,
    InvalidObject = 20,
    InvalidClass = 21,
    InvalidMethodId = 23,
    InvalidLocation = 24,
    InvalidFieldId = 25,
    InvalidFrameId = 30,
    NoMoreFrames = 31,
    OpaqueFrame = 32,
    TypeMismatch = 34,
    InvalidSlot = 35,
    NotImplemented = 99,
    AbsentInformation = 101,
    InvalidEventType = 102,
    IllegalArgument = 103,
    OutOfMemory = 110,
    VmDead = 112,
    Internal = 113,
    InvalidLength = 504,
    InvalidString = 506,
    InvalidArray = 508,
}

pub(super) type Result<T> = std::result::Result<T, Fault>;

/// A command of the other side.
pub(super) struct Command {
    pub id: u32,
    pub set: u8,
    pub number: u8,
    pub data: Vec<u8>,
}

/// The next command. None at the end of the stream.
pub(super) fn read_command(from: &mut impl Read) -> io::Result<Option<Command>> {
    loop {
        let mut head = [0; HEAD];
        match from.read(&mut head[..1])? {
            0 => return Ok(None),
            _ => from.read_exact(&mut head[1..])?,
        }
        let word = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let length = word(0) as usize;
        if !(HEAD..=LONGEST).contains(&length) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a packet with {length} bytes")));
        }
        let mut data = vec![0; length - HEAD];
        from.read_exact(&mut data)?;
        // Answers to what the runtime sends have nothing that it needs.
        if head[8] & REPLY == 0 {
            return Ok(Some(Command { id: word(4), set: head[9], number: head[10], data }));
        }
    }
}

pub(super) fn write_reply(to: &mut impl Write, id: u32, result: &Result<Out>) -> io::Result<()> {
    let (fault, data) = match result {
        Ok(out) => (0, &out.0[..]),
        Err(fault) => (*fault as u16, &[][..]),
    };
    let mut packet = head(id, data.len(), REPLY);
    packet.extend(fault.to_be_bytes());
    packet.extend(data);
    to.write_all(&packet)
}

pub(super) fn write_command(to: &mut impl Write, id: u32, set: u8, number: u8, data: &Out) -> io::Result<()> {
    let mut packet = head(id, data.0.len(), 0);
    packet.extend([set, number]);
    packet.extend(&data.0);
    to.write_all(&packet)
}

fn head(id: u32, length: usize, flags: u8) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEAD + length);
    packet.extend(((HEAD + length) as u32).to_be_bytes());
    packet.extend(id.to_be_bytes());
    packet.push(flags);
    packet
}

/// Reads the data of a command.
pub(super) struct In<'a>(pub &'a [u8]);

impl In<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (now, rest) = self.0.split_first_chunk().ok_or(Fault::IllegalArgument)?;
        self.0 = rest;
        Ok(*now)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take::<1>()?[0])
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.take().map(u16::from_be_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.take().map(u32::from_be_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.take().map(u64::from_be_bytes)
    }

    /// A number of things that follow. Each has a byte at least, so a wrong number is found before memory is taken for it.
    pub fn count(&mut self) -> Result<usize> {
        let count = self.u32()? as usize;
        if count > self.0.len() { Err(Fault::IllegalArgument) } else { Ok(count) }
    }

    pub fn bytes(&mut self, count: usize) -> Result<&[u8]> {
        let (now, rest) = self.0.split_at_checked(count).ok_or(Fault::IllegalArgument)?;
        self.0 = rest;
        Ok(now)
    }

    pub fn text(&mut self) -> Result<String> {
        let count = self.count()?;
        String::from_utf8(self.bytes(count)?.to_vec()).map_err(|_| Fault::IllegalArgument)
    }
}

/// Collects the data of a reply or of a command.
#[derive(Default, Clone, Debug)]
pub(super) struct Out(pub Vec<u8>);

impl Out {
    pub fn u8(&mut self, v: u8) -> &mut Out {
        self.0.push(v);
        self
    }

    pub fn flag(&mut self, v: bool) -> &mut Out {
        self.u8(v.into())
    }

    pub fn u16(&mut self, v: u16) -> &mut Out {
        self.0.extend(v.to_be_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Out {
        self.0.extend(v.to_be_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Out {
        self.0.extend(v.to_be_bytes());
        self
    }

    pub fn count(&mut self, v: usize) -> &mut Out {
        self.u32(v as u32)
    }

    pub fn text(&mut self, v: &str) -> &mut Out {
        self.count(v.len());
        self.0.extend(v.as_bytes());
        self
    }

    /// The number of the items, and then each of them.
    pub fn list<T>(
        &mut self,
        items: impl IntoIterator<Item = T>,
        mut one: impl FnMut(&mut Out, T),
    ) -> &mut Out {
        let at = self.0.len();
        self.u32(0);
        let mut count = 0u32;
        for item in items {
            one(self, item);
            count += 1;
        }
        self.0[at..at + 4].copy_from_slice(&count.to_be_bytes());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_come_back() {
        let mut data = Out::default();
        data.u8(7).u16(0x102).u32(3).u64(1 << 40).text("aä").list([1u8, 2], |o, v| _ = o.u8(v));
        let mut stream = Vec::new();
        // A reply in between is passed over.
        write_reply(&mut stream, 5, &Err(Fault::InvalidClass)).unwrap();
        write_command(&mut stream, 9, 64, 100, &data).unwrap();
        let mut from = &stream[..];
        let c = read_command(&mut from).unwrap().unwrap();
        assert_eq!((c.id, c.set, c.number), (9, 64, 100));
        let mut r = In(&c.data);
        assert_eq!((r.u8(), r.u16(), r.u32(), r.u64()), (Ok(7), Ok(0x102), Ok(3), Ok(1 << 40)));
        assert_eq!((r.text(), r.count(), r.u8(), r.u8()), (Ok("aä".into()), Ok(2), Ok(1), Ok(2)));
        assert_eq!(r.u8(), Err(Fault::IllegalArgument));
        assert!(read_command(&mut from).unwrap().is_none());
    }

    #[test]
    fn wrong_packets_are_errors() {
        assert!(read_command(&mut &[0, 0, 0, 5, 0, 0, 0, 1, 0, 1, 1][..]).is_err());
        assert!(read_command(&mut &[0xff, 0, 0, 5, 0, 0, 0, 1, 0, 1, 1][..]).is_err());
        assert!(read_command(&mut &[0, 0, 0, 12, 0, 0, 0, 1, 0, 1, 1][..]).is_err());
        assert_eq!(In(&[0xff, 0xff, 0xff, 0xff, 1]).text(), Err(Fault::IllegalArgument));
    }
}
