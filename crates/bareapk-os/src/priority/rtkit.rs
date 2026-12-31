//! One call to the service `rtkit` over the system bus. The messages are short and always the same, so this needs no library for
//! the bus.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const BUS: [&str; 2] = ["/run/dbus/system_bus_socket", "/var/run/dbus/system_bus_socket"];
/// The bus may have to start the service.
const PATIENCE: Duration = Duration::from_secs(5);

/// Kinds of messages.
const CALL: u8 = 1;
const RETURN: u8 = 2;
const ERROR: u8 = 3;

/// The longest answer that is still one of this service.
const LONGEST: usize = 64 << 10;

/// Gives a thread of this process a nice value.
pub fn raise(thread: i32, nice: i32) -> Result<()> {
    let bus = BUS.iter().find_map(|path| UnixStream::connect(path).ok());
    let mut bus = bus.ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no system bus"))?;
    bus.set_read_timeout(Some(PATIENCE))?;
    bus.set_write_timeout(Some(PATIENCE))?;
    // SAFETY: the call has no arguments.
    let user = unsafe { libc::getuid() };
    ask(&mut bus, user, thread, nice)
}

fn ask(bus: &mut (impl Read + Write), user: u32, thread: i32, nice: i32) -> Result<()> {
    let user: String = user.to_string().bytes().map(|b| format!("{b:02x}")).collect();
    bus.write_all(format!("\0AUTH EXTERNAL {user}\r\n").as_bytes())?;
    let mut answer = [0; 3];
    bus.read_exact(&mut answer)?;
    if &answer != b"OK " {
        return Err(Error::new(ErrorKind::PermissionDenied, "the system bus does not know this user"));
    }
    while answer[2] != b'\n' {
        bus.read_exact(&mut answer[2..])?;
    }
    bus.write_all(b"BEGIN\r\n")?;
    let own = ["org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello"];
    call(bus, &message(1, own, "", &[]))?;
    let service = "org.freedesktop.RealtimeKit1";
    let place = [service, "/org/freedesktop/RealtimeKit1", service, "MakeThreadHighPriority"];
    let body = [&(thread as u64).to_le_bytes()[..], &nice.to_le_bytes()].concat();
    call(bus, &message(2, place, "ti", &body))
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

/// A call of a method: who has it, on what object, of what interface, and its name.
fn message(
    serial: u32,
    [service, object, interface, method]: [&str; 4],
    types: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    for (code, kind, text) in
        [(1, b'o', object), (2, b's', interface), (3, b's', method), (6, b's', service), (8, b'g', types)]
    {
        if text.is_empty() {
            continue;
        }
        pad(&mut fields, 8);
        fields.extend([code, 1, kind, 0]);
        // A list of types has a short length.
        if kind == b'g' {
            fields.push(text.len() as u8);
        } else {
            fields.extend((text.len() as u32).to_le_bytes());
        }
        fields.extend(text.as_bytes());
        fields.push(0);
    }
    let mut out = vec![b'l', CALL, 0, 1];
    for number in [body.len() as u32, serial, fields.len() as u32] {
        out.extend(number.to_le_bytes());
    }
    out.extend(fields);
    pad(&mut out, 8);
    out.extend(body);
    out
}

/// Sends a call and waits for its answer.
fn call(bus: &mut (impl Read + Write), message: &[u8]) -> Result<()> {
    bus.write_all(message)?;
    loop {
        let mut head = [0; 16];
        bus.read_exact(&mut head)?;
        let number = |at: usize| {
            let bytes = [head[at], head[at + 1], head[at + 2], head[at + 3]];
            if head[0] == b'l' { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) }
        };
        let length = (number(12) as usize).next_multiple_of(8).saturating_add(number(4) as usize);
        if length > LONGEST {
            return Err(Error::new(ErrorKind::InvalidData, "the system bus sent a message that is too long"));
        }
        bus.read_exact(&mut vec![0; length])?;
        match head[1] {
            RETURN => return Ok(()),
            ERROR => return Err(Error::new(ErrorKind::PermissionDenied, "the service has refused")),
            // Signals come at any time.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives what a bus has said, and keeps what it hears.
    struct Bus(std::io::Cursor<Vec<u8>>, Vec<u8>);

    impl Read for Bus {
        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            self.0.read(out)
        }
    }

    impl Write for Bus {
        fn write(&mut self, data: &[u8]) -> Result<usize> {
            self.1.extend(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// A message with some fields that nobody reads.
    fn said(kind: u8, body: usize) -> Vec<u8> {
        let mut out = vec![b'l', kind, 1, 1];
        for number in [body as u32, 7, 5] {
            out.extend(number.to_le_bytes());
        }
        out.resize(16 + 8 + body, 0);
        out
    }

    fn with(answers: &[(u8, usize)]) -> (Result<()>, Vec<u8>) {
        let mut all = b"OK 0123456789abcdef\r\n".to_vec();
        all.extend(answers.iter().flat_map(|(kind, body)| said(*kind, *body)));
        let mut bus = Bus(std::io::Cursor::new(all), Vec::new());
        (ask(&mut bus, 1000, 4711, -11), bus.1)
    }

    #[test]
    fn the_service_hears_the_thread_and_the_value() {
        // The bus greets with a signal between both answers.
        let (result, heard) = with(&[(RETURN, 10), (4, 10), (RETURN, 0)]);
        result.unwrap();
        assert!(heard.starts_with(b"\0AUTH EXTERNAL 31303030\r\nBEGIN\r\nl\x01\0\x01"));
        assert!(heard.ends_with(&[0x67, 0x12, 0, 0, 0, 0, 0, 0, 0xf5, 0xff, 0xff, 0xff]));
        let refused = with(&[(RETURN, 10), (ERROR, 30)]).0.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
        assert!(with(&[(RETURN, 10)]).0.is_err());
    }

    #[test]
    fn messages_have_their_form() {
        let m = message(9, ["a.b", "/a", "a.b", "Go"], "ti", &[1; 12]);
        assert_eq!(m[..16], [b'l', 1, 0, 1, 12, 0, 0, 0, 9, 0, 0, 0, 72, 0, 0, 0]);
        assert_eq!(m[16..27], [1, 1, b'o', 0, 2, 0, 0, 0, b'/', b'a', 0]);
        // The fields and the body begin at a multiple of 8.
        assert_eq!((m[32], m[48], m[64], m[80]), (2, 3, 6, 8));
        assert_eq!((m.len(), &m[88..]), (100, &[1; 12][..]));
    }
}
