//! What commands read from and write to: streams of the caller, files of the device and pipes between commands.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::Arc;

use bareapk_os::{Fd, Os};
use parking_lot::{Condvar, Mutex};

/// Why a command ends early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Nobody reads the output any more, or the caller has gone.
    Closed,
    /// `exit` with this code.
    Exit(i32),
    /// `return` from a function.
    Return(i32),
    /// `break` and `continue`, with the number of loops that they leave.
    Break(u32),
    Continue(u32),
}

/// The exit code, or why there is none.
pub(crate) type Done = Result<i32, Stop>;

trait Source: Send + Sync {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
}

trait Sink: Send + Sync {
    fn write(&self, data: &[u8]) -> io::Result<()>;

    /// If it is known already that nobody reads any more.
    fn is_closed(&self) -> bool {
        false
    }
}

#[derive(Clone)]
pub(crate) struct Input(Arc<dyn Source>);

#[derive(Clone)]
pub(crate) struct Output(Arc<dyn Sink>);

struct Reader(Mutex<Box<dyn Read + Send>>);

impl Source for Reader {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.lock().read(buffer)
    }
}

struct Writer(Mutex<Box<dyn Write + Send>>);

impl Sink for Writer {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut to = self.0.lock();
        to.write_all(data)?;
        to.flush()
    }
}

/// `/dev/null` and a stream that is over.
struct Nothing;

impl Source for Nothing {
    fn read(&self, _buffer: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

impl Sink for Nothing {
    fn write(&self, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

/// Bytes that are there already, for `<<` and `<<<`.
struct Text(Mutex<io::Cursor<Vec<u8>>>);

impl Source for Text {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.lock().read(buffer)
    }
}

/// Collects output, for `$(...)`.
#[derive(Clone, Default)]
pub(crate) struct Capture(Arc<Mutex<Vec<u8>>>);

impl Sink for Capture {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        self.0.lock().extend_from_slice(data);
        Ok(())
    }
}

impl Capture {
    pub fn output(&self) -> Output {
        Output(Arc::new(self.clone()))
    }

    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.0.lock())
    }
}

/// An open file of the device.
struct GuestFile {
    os: Arc<Os>,
    fd: Fd,
    /// If the file was opened for a command. Files of a caller stay open.
    owned: bool,
}

impl Drop for GuestFile {
    fn drop(&mut self) {
        if self.owned {
            // Errors of writing were reported when it was written.
            let _ = self.os.close(self.fd);
        }
    }
}

fn failure(error: bareapk_os::Errno) -> io::Error {
    let kind =
        if error == bareapk_os::Errno::EPIPE { io::ErrorKind::BrokenPipe } else { io::ErrorKind::Other };
    io::Error::new(kind, error.message())
}

impl Source for GuestFile {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.os.read(self.fd, buffer).map_err(failure)
    }
}

impl Sink for GuestFile {
    fn write(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let count = self.os.write(self.fd, data).map_err(failure)?;
            data = &data[count.min(data.len())..];
        }
        Ok(())
    }
}

/// The room of a pipe, as on Linux.
const PIPE: usize = 64 << 10;

#[derive(Default)]
struct PipeState {
    data: VecDeque<u8>,
    no_writer: bool,
    no_reader: bool,
}

#[derive(Default)]
struct Pipe {
    state: Mutex<PipeState>,
    changed: Condvar,
}

struct PipeEnd(Arc<Pipe>);
struct PipeStart(Arc<Pipe>);

impl Drop for PipeEnd {
    fn drop(&mut self) {
        self.0.state.lock().no_reader = true;
        self.0.changed.notify_all();
    }
}

impl Drop for PipeStart {
    fn drop(&mut self) {
        self.0.state.lock().no_writer = true;
        self.0.changed.notify_all();
    }
}

impl Source for PipeEnd {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut state = self.0.state.lock();
        while state.data.is_empty() && !state.no_writer {
            self.0.changed.wait(&mut state);
        }
        let count = state.data.read(buffer)?;
        self.0.changed.notify_all();
        Ok(count)
    }
}

impl Sink for PipeStart {
    fn write(&self, mut data: &[u8]) -> io::Result<()> {
        let mut state = self.0.state.lock();
        while !data.is_empty() {
            if state.no_reader {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let room = PIPE.saturating_sub(state.data.len()).min(data.len());
            if room == 0 {
                self.0.changed.wait(&mut state);
                continue;
            }
            state.data.extend(&data[..room]);
            data = &data[room..];
            self.0.changed.notify_all();
        }
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.0.state.lock().no_reader
    }
}

pub(crate) fn pipe() -> (Output, Input) {
    let pipe = Arc::new(Pipe::default());
    (Output(Arc::new(PipeStart(pipe.clone()))), Input(Arc::new(PipeEnd(pipe))))
}

impl Input {
    pub fn new(from: Box<dyn Read + Send>) -> Input {
        Input(Arc::new(Reader(Mutex::new(from))))
    }

    pub fn nothing() -> Input {
        Input(Arc::new(Nothing))
    }

    pub fn text(text: impl Into<Vec<u8>>) -> Input {
        Input(Arc::new(Text(Mutex::new(io::Cursor::new(text.into())))))
    }

    /// A file of the device, which is closed when nobody reads it any more.
    pub fn file(os: &Arc<Os>, fd: Fd) -> Input {
        Input(Arc::new(GuestFile { os: os.clone(), fd, owned: true }))
    }

    pub fn descriptor(os: &Arc<Os>, fd: Fd) -> Input {
        Input(Arc::new(GuestFile { os: os.clone(), fd, owned: false }))
    }

    pub fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }

    /// Everything until the end.
    pub fn all(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buffer = vec![0; 32 << 10];
        loop {
            match self.read(&mut buffer)? {
                0 => return Ok(out),
                count => out.extend_from_slice(&buffer[..count]),
            }
        }
    }

    /// One line without its end, read byte by byte so that the rest stays for the next command. None at the end.
    pub fn line(&self) -> io::Result<Option<Vec<u8>>> {
        let mut out = Vec::new();
        let mut byte = [0];
        loop {
            match self.read(&mut byte)? {
                0 if out.is_empty() => return Ok(None),
                0 => return Ok(Some(out)),
                _ if byte[0] == b'\n' => return Ok(Some(out)),
                _ => out.push(byte[0]),
            }
        }
    }
}

impl Output {
    pub fn new(to: Box<dyn Write + Send>) -> Output {
        Output(Arc::new(Writer(Mutex::new(to))))
    }

    pub fn nothing() -> Output {
        Output(Arc::new(Nothing))
    }

    pub fn file(os: &Arc<Os>, fd: Fd) -> Output {
        Output(Arc::new(GuestFile { os: os.clone(), fd, owned: true }))
    }

    pub fn descriptor(os: &Arc<Os>, fd: Fd) -> Output {
        Output(Arc::new(GuestFile { os: os.clone(), fd, owned: false }))
    }

    pub fn write(&self, data: &[u8]) -> Result<(), Stop> {
        self.0.write(data).map_err(|_| Stop::Closed)
    }

    /// For commands that wait for something to write: gives an error when nobody reads any more.
    pub fn check(&self) -> Result<(), Stop> {
        if self.0.is_closed() { Err(Stop::Closed) } else { Ok(()) }
    }
}

/// The three streams of a command.
#[derive(Clone)]
pub(crate) struct Io {
    pub input: Input,
    pub output: Output,
    pub error: Output,
}

/// Reads an input in lines, with a buffer.
pub(crate) struct Lines {
    input: Input,
    buffer: Vec<u8>,
    at: usize,
    over: bool,
}

impl Lines {
    pub fn new(input: Input) -> Lines {
        Lines { input, buffer: Vec::new(), at: 0, over: false }
    }

    /// The next line with its end, if it has one.
    pub fn next(&mut self) -> Option<Vec<u8>> {
        let mut seen = self.at;
        loop {
            if let Some(end) = self.buffer[seen..].iter().position(|b| *b == b'\n') {
                let line = self.buffer[self.at..=seen + end].to_vec();
                self.at = seen + end + 1;
                return Some(line);
            }
            if self.over {
                let rest = self.buffer[self.at..].to_vec();
                self.at = self.buffer.len();
                return (!rest.is_empty()).then_some(rest);
            }
            self.buffer.drain(..self.at);
            self.at = 0;
            seen = self.buffer.len();
            let mut more = vec![0; 32 << 10];
            match self.input.read(&mut more) {
                Ok(count) if count > 0 => self.buffer.extend_from_slice(&more[..count]),
                _ => self.over = true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipes_carry_more_than_their_room() {
        let (start, end) = pipe();
        let writer = std::thread::spawn(move || start.write(&vec![7; PIPE * 3 + 5]));
        assert_eq!(end.all().unwrap().len(), PIPE * 3 + 5);
        writer.join().unwrap().unwrap();
        let (start, end) = pipe();
        drop(end);
        assert_eq!(start.write(b"a"), Err(Stop::Closed));
    }

    #[test]
    fn lines_keep_their_ends() {
        let mut lines = Lines::new(Input::text("a\n\nb"));
        assert_eq!(
            [lines.next(), lines.next(), lines.next(), lines.next()].map(|l| l.map(|l| l.len())),
            [Some(2), Some(1), Some(1), None]
        );
        let input = Input::text("x\ny\n");
        assert_eq!((input.line().unwrap(), input.all().unwrap()), (Some(b"x".to_vec()), b"y\n".to_vec()));
    }
}
