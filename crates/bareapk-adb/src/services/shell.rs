//! `adb shell` and `adb exec-out`.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use bareapk_shell::{Shell, Size, Streams};

use super::exactly;
use crate::link::{Link, spawn};
use crate::stream::{Reader, Stream, Writer};

/// Kinds of packets in the second version of the shell protocol.
const STDIN: u8 = 0;
const STDOUT: u8 = 1;
const STDERR: u8 = 2;
const EXIT: u8 = 3;
const CLOSE_STDIN: u8 = 4;
const WINDOW_SIZE: u8 = 5;

/// A terminal that does not say its size.
const USUAL_SIZE: Size = Size { columns: 80, rows: 24 };
/// How long to wait for the size. Clients send it first.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long a command goes on after its client has gone, when it reads nothing.
const FAREWELL: Duration = Duration::from_secs(1);
/// How many blocks of input wait for a command that does not read them, and their size.
const BLOCKS: usize = 16;
const BLOCK: usize = 32 << 10;

/// How the client wants a command to run.
struct Kind {
    /// Output, errors and exit code come apart.
    has_packets: bool,
    has_terminal: bool,
}

impl Kind {
    /// `name` is `shell` with options after commas: `v2`, `raw`, `pty`, `TERM=...`.
    fn of(name: &str, command: &str) -> Kind {
        let mut kind = Kind { has_packets: false, has_terminal: command.is_empty() };
        for option in name.split(',').skip(1) {
            match option {
                "v2" => kind.has_packets = true,
                "raw" => kind.has_terminal = false,
                "pty" => kind.has_terminal = true,
                _ => {}
            }
        }
        kind
    }
}

pub(crate) fn run(link: &Arc<Link>, name: &str, command: &str, stream: &Arc<Stream>) -> bool {
    let kind = Kind::of(name, command);
    let shell = Shell::new(link.shared.device.clone(), link.shared.user());
    if kind.has_packets {
        let (typed, input) = channel();
        let (say_size, size) = sync_channel(1);
        let (output, error) =
            (Packets { stream: stream.clone(), id: STDOUT }, Packets { stream: stream.clone(), id: STDERR });
        // A terminal has one stream for both.
        let streams = if kind.has_terminal {
            Streams::new(Typed::new(input), output.clone(), output.clone())
        } else {
            Streams::new(Typed::new(input), output.clone(), error)
        };
        let (stopper, reader) = (streams.stopper(), Reader(stream.clone()));
        let started = spawn("adb input", move || {
            let _ = unpack(reader, &typed, &say_size);
            stopper.stop();
        });
        if started.is_err() {
            return true;
        }
        let size =
            if kind.has_terminal { size.recv_timeout(PATIENCE).unwrap_or(USUAL_SIZE) } else { USUAL_SIZE };
        let code = start(&shell, command, streams, kind.has_terminal.then_some(size));
        let _ = Packets { stream: stream.clone(), id: EXIT }.write_all(&[code as u8]);
    } else {
        let (typed, input) = sync_channel(BLOCKS);
        let writer = Writer(stream.clone());
        let input = Typed::new(input);
        let reads = input.reads.clone();
        let streams = Streams::new(input, writer.clone(), writer);
        let (stopper, reader) = (streams.stopper(), Reader(stream.clone()));
        let started = spawn("adb input", move || {
            pass(reader, &typed);
            drop(typed);
            // The client has gone. A phone sends `SIGHUP` then, and here the command can take the rest of its input first.
            let (mut last, mut since) = (0, Instant::now());
            while since.elapsed() < FAREWELL {
                std::thread::sleep(FAREWELL / 20);
                let now = reads.load(Ordering::Relaxed);
                if now != last {
                    (last, since) = (now, Instant::now());
                }
            }
            stopper.stop();
        });
        if started.is_ok() {
            start(&shell, command, streams, kind.has_terminal.then_some(USUAL_SIZE));
        }
    }
    true
}

fn start(shell: &Shell, command: &str, streams: Streams, terminal: Option<Size>) -> i32 {
    let streams = match terminal {
        Some(size) => streams.terminal(size),
        None => streams,
    };
    if command.is_empty() { shell.interact(streams) } else { shell.run(command, streams) }
}

/// Gives the command what the client sends, until that one goes or the command has ended.
fn pass(mut from: Reader, typed: &SyncSender<Vec<u8>>) {
    let mut block = vec![0; BLOCK];
    while let Ok(count @ 1..) = from.read(&mut block) {
        if typed.send(block[..count].to_vec()).is_err() {
            return;
        }
    }
}

/// Takes the packets of the client apart, until it goes.
fn unpack(mut from: Reader, typed: &Sender<Vec<u8>>, size: &SyncSender<Size>) -> io::Result<()> {
    loop {
        let [id, length @ ..] = exactly::<5>(&mut from)?;
        let length = u64::from(u32::from_le_bytes(length));
        let mut data = Vec::new();
        if from.by_ref().take(length).read_to_end(&mut data)? as u64 != length {
            return Ok(());
        }
        match id {
            // The command may have ended without reading all of it.
            STDIN if !data.is_empty() => drop(typed.send(data)),
            CLOSE_STDIN => drop(typed.send(Vec::new())),
            // Only the first size counts, because the shell asks once.
            WINDOW_SIZE => drop(parse_size(&data).map(|parsed| size.try_send(parsed))),
            _ => {}
        }
    }
}

/// `ROWSxCOLUMNS,WIDTHxHEIGHT`, with a zero at the end.
fn parse_size(data: &[u8]) -> Option<Size> {
    let text = std::str::from_utf8(data).ok()?;
    let (rows, columns) = text.split(',').next()?.split_once('x')?;
    let size = Size { rows: rows.trim().parse().ok()?, columns: columns.trim().parse().ok()? };
    (size.rows > 0 && size.columns > 0).then_some(size)
}

/// What the client types. An empty block is its end.
struct Typed {
    blocks: Receiver<Vec<u8>>,
    block: Vec<u8>,
    at: usize,
    is_over: bool,
    /// How often the command has asked for input.
    reads: Arc<AtomicU64>,
}

impl Typed {
    fn new(blocks: Receiver<Vec<u8>>) -> Typed {
        Typed { blocks, block: Vec::new(), at: 0, is_over: false, reads: Arc::default() }
    }
}

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            // An install that has all its bytes asks for nothing, and the client waits for the answer.
            return Ok(0);
        }
        self.reads.fetch_add(1, Ordering::Relaxed);
        while self.at == self.block.len() && !self.is_over {
            self.block = self.blocks.recv().unwrap_or_default();
            self.at = 0;
            self.is_over = self.block.is_empty();
        }
        let count = (&self.block[self.at..]).read(buf)?;
        self.at += count;
        Ok(count)
    }
}

/// Writes blocks with their kind and length in front.
#[derive(Clone)]
struct Packets {
    stream: Arc<Stream>,
    id: u8,
}

impl Write for Packets {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let data = &data[..data.len().min(64 << 10)];
        let mut packet = Vec::with_capacity(5 + data.len());
        packet.push(self.id);
        packet.extend((data.len() as u32).to_le_bytes());
        packet.extend(data);
        self.stream.send(&packet)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_of_nothing_does_not_wait() {
        let (typed, input) = channel();
        let mut input = Typed::new(input);
        typed.send(vec![1, 2, 3]).unwrap();
        let mut block = [0; 8];
        assert_eq!((input.read(&mut block[..2]).unwrap(), input.read(&mut block[..0]).unwrap()), (2, 0));
        assert_eq!(input.read(&mut block).unwrap(), 1);
        // The client is still there, and sends nothing.
        assert_eq!(input.read(&mut block[..0]).unwrap(), 0);
        drop(typed);
        assert_eq!(input.read(&mut block).unwrap(), 0);
    }

    #[test]
    fn reads_options_and_sizes() {
        let kind = |name, command| {
            let kind = Kind::of(name, command);
            (kind.has_packets, kind.has_terminal)
        };
        assert_eq!(kind("shell", ""), (false, true));
        assert_eq!(kind("shell", "ls"), (false, false));
        assert_eq!(kind("shell,v2,TERM=xterm-256color,raw", "ls"), (true, false));
        assert_eq!(kind("shell,v2,TERM=xterm-256color,pty", "top"), (true, true));
        assert_eq!(parse_size(b"48x120,960x768\0"), Some(Size { rows: 48, columns: 120 }));
        assert_eq!(parse_size(b"0x0,0x0\0"), None);
        assert_eq!(parse_size(b"tall"), None);
    }
}
