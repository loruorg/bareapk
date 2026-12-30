//! Messages of the protocol: a head of 24 bytes and up to 1 MiB of data.

use std::io::{self, Read, Write};

/// What the first message of a connection says about the version. From this version on data has no checksum.
pub const VERSION: u32 = 0x0100_0001;
/// Most data in one message.
pub const MAX_DATA: usize = 1 << 20;

/// What a message is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Command {
    Connect = u32::from_le_bytes(*b"CNXN"),
    Auth = u32::from_le_bytes(*b"AUTH"),
    Open = u32::from_le_bytes(*b"OPEN"),
    Okay = u32::from_le_bytes(*b"OKAY"),
    Write = u32::from_le_bytes(*b"WRTE"),
    Close = u32::from_le_bytes(*b"CLSE"),
}

impl Command {
    fn of(word: u32) -> Option<Command> {
        use Command::*;
        [Connect, Auth, Open, Okay, Write, Close].into_iter().find(|c| *c as u32 == word)
    }
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub command: Command,
    pub first: u32,
    pub second: u32,
    pub data: Vec<u8>,
}

fn invalid(text: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.into())
}

/// Reads the next message. Commands that nobody knows are skipped, as a phone does it.
pub fn read(from: &mut impl Read) -> io::Result<Message> {
    loop {
        let mut head = [0; 24];
        from.read_exact(&mut head)?;
        let word = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let length = word(12) as usize;
        if word(20) != !word(0) {
            return Err(invalid("this is not adb"));
        }
        if length > MAX_DATA {
            return Err(invalid(format!("a message has {length} bytes, and {MAX_DATA} is the most")));
        }
        let mut data = vec![0; length];
        from.read_exact(&mut data)?;
        if let Some(command) = Command::of(word(0)) {
            return Ok(Message { command, first: word(4), second: word(8), data });
        }
    }
}

/// Writes one message.
pub fn write(to: &mut impl Write, command: Command, first: u32, second: u32, data: &[u8]) -> io::Result<()> {
    // Old clients still check the sum of the bytes.
    let sum = data.iter().fold(0u32, |sum, byte| sum.wrapping_add(u32::from(*byte)));
    let words = [command as u32, first, second, data.len() as u32, sum, !(command as u32)];
    let mut bytes = Vec::with_capacity(24 + data.len());
    bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
    bytes.extend_from_slice(data);
    to.write_all(&bytes)?;
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let mut bytes = Vec::new();
        write(&mut bytes, Command::Open, 7, 0, b"shell:ls\0").unwrap();
        assert_eq!(bytes.len(), 24 + 9);
        let message = read(&mut bytes.as_slice()).unwrap();
        assert_eq!(
            message,
            Message { command: Command::Open, first: 7, second: 0, data: b"shell:ls\0".to_vec() }
        );
    }

    #[test]
    fn refuses_other_protocols_and_large_messages() {
        assert!(read(&mut &b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"[..]).is_err());
        let mut bytes = Vec::new();
        write(&mut bytes, Command::Write, 1, 1, b"").unwrap();
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&mut bytes.as_slice()).unwrap_err().to_string().contains("4294967295 bytes"));
    }

    #[test]
    fn skips_commands_of_the_future() {
        let mut bytes = Vec::new();
        write(&mut bytes, Command::Okay, 1, 1, b"abc").unwrap();
        let new = u32::from_le_bytes(*b"NEWC");
        bytes[0..4].copy_from_slice(&new.to_le_bytes());
        bytes[20..24].copy_from_slice(&(!new).to_le_bytes());
        write(&mut bytes, Command::Close, 3, 4, b"").unwrap();
        assert_eq!(read(&mut bytes.as_slice()).unwrap().command, Command::Close);
    }
}
