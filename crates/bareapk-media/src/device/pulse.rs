//! PulseAudio, and PipeWire, which speaks the same language. The program talks to the server over its socket, so no library
//! of the system is necessary.

use std::ffi::CString;
use std::io::{BufReader, Cursor, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pulseaudio::protocol::{
    AuthParams, AuthReply, ChannelMap, ChannelVolume, Command, CommandReply, CreatePlaybackStreamReply,
    CreateRecordStreamReply, DEFAULT_SINK, DEFAULT_SOURCE, MAX_VERSION, PlaybackStreamParams, Prop, Props,
    ProtocolError, RecordStreamParams, SampleFormat, SampleSpec, SetClientNameReply,
    SetPlaybackStreamBufferAttrParams, read_descriptor, read_reply_message,
    stream::{BufferAttr, StreamFlags},
    write_command_message, write_memblock,
};
use pulseaudio::{cookie_path_from_env, socket_path_from_env};

use super::{Care, Device, Fill, Hear, NoDevice};
use crate::mixer::Frame;

/// Sound that waits at the server and in its device, in milliseconds: at first, and at most, after gaps. With less than the first
/// number, PipeWire works in shorter turns than usual, and it is late more often.
const WAITS: (u32, u32) = (60, 120);
/// Sound that the server gets after a gap without asking, in milliseconds.
const AFTER_GAP: u32 = 20;
/// Parts in which the server sends a second of the microphone.
const PARTS: u32 = 50;
/// A server that does not answer is no server.
const PATIENCE: Duration = Duration::from_secs(2);
/// Frames that go to the server together.
const BLOCK: usize = 960;
/// The longest message that is still one of a sound server.
const LONGEST: usize = 16 << 20;

/// The channel of messages that are commands.
const CONTROL: u32 = u32::MAX;

fn bad(e: impl std::fmt::Display) -> NoDevice {
    NoDevice(e.to_string())
}

struct Connection {
    from: BufReader<UnixStream>,
    to: UnixStream,
    version: u16,
    /// Commands so far. Each one has a number.
    count: u32,
    body: Vec<u8>,
}

impl Connection {
    fn open() -> Result<Connection, NoDevice> {
        let path = socket_path_from_env().ok_or_else(|| bad("no sound server runs"))?;
        Connection::over(UnixStream::connect(path).map_err(bad)?)
    }

    fn over(to: UnixStream) -> Result<Connection, NoDevice> {
        to.set_read_timeout(Some(PATIENCE)).map_err(bad)?;
        to.set_write_timeout(Some(PATIENCE)).map_err(bad)?;
        let from = BufReader::new(to.try_clone().map_err(bad)?);
        let mut own = Connection { from, to, version: MAX_VERSION, count: 0, body: Vec::new() };
        let cookie = cookie_path_from_env().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
        let auth = AuthParams { version: MAX_VERSION, supports_shm: false, supports_memfd: false, cookie };
        let server: AuthReply = own.ask(Command::Auth(auth)).map_err(bad)?;
        own.version = MAX_VERSION.min(server.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"BareAPK");
        if let Ok(id) = CString::new(std::process::id().to_string()) {
            props.set(Prop::ApplicationProcessId, id);
        }
        let _: SetClientNameReply = own.ask(Command::SetClientName(props)).map_err(bad)?;
        Ok(own)
    }

    fn tell(&mut self, command: Command) -> Result<(), ProtocolError> {
        self.count += 1;
        write_command_message(&mut self.to, self.count, &command, self.version)
    }

    /// Asks before there is a stream. Until then the server only answers.
    fn ask<R: CommandReply>(&mut self, command: Command) -> Result<R, ProtocolError> {
        self.tell(command)?;
        Ok(read_reply_message(&mut self.from, self.version)?.1)
    }

    /// Waits for the next message. Its bytes are in `body`, and the result is its channel.
    fn next(&mut self) -> Result<u32, ProtocolError> {
        let head = read_descriptor(&mut self.from)?;
        let length = head.length as usize;
        if length > LONGEST {
            return Err(ProtocolError::Invalid(format!("a message of {length} bytes")));
        }
        self.body.resize(length, 0);
        self.from.read_exact(&mut self.body)?;
        Ok(head.channel)
    }

    /// The command of the last message. A newer server may say what nobody here knows.
    fn command(&self) -> Option<Command> {
        Some(Command::read_tag_prefixed(&mut Cursor::new(&self.body), self.version).ok()?.1)
    }

    /// Works with the messages of a stream on a thread of its own, until the server or the owner ends it.
    fn serve(
        mut self,
        name: &str,
        work: impl FnOnce(&mut Connection) -> Result<(), ProtocolError> + Send + 'static,
    ) -> Result<Box<dyn Device>, NoDevice> {
        // A server has nothing to say for a long time when it sleeps.
        self.to.set_read_timeout(None).map_err(bad)?;
        let (socket, lost) = (self.to.try_clone().map_err(bad)?, Arc::new(AtomicBool::new(false)));
        let end = lost.clone();
        let run = move || {
            // Every end of the work is the end of the stream, whatever its reason.
            let _ = work(&mut self);
            end.store(true, Ordering::Relaxed);
        };
        std::thread::Builder::new().name(name.to_owned()).spawn(run).map_err(bad)?;
        Ok(Box::new(Open { socket, lost }))
    }
}

struct Open {
    socket: UnixStream,
    lost: Arc<AtomicBool>,
}

impl Device for Open {
    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // The thread wakes up and ends. A socket that is closed already is no fault.
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

fn sound(rate: u32) -> SampleSpec {
    SampleSpec { format: SampleFormat::Float32Le, channels: 2, sample_rate: rate }
}

/// The buffer at the server. After a gap it begins as soon as a turn is there.
fn buffer(rate: u32, ms: u32) -> BufferAttr {
    let bytes = |ms: u32| rate * ms / 1000 * size_of::<Frame>() as u32;
    BufferAttr {
        target_length: bytes(ms),
        pre_buffering: bytes(ms / 4),
        minimum_request_length: bytes(10),
        ..BufferAttr::default()
    }
}

pub fn open(rate: u32, fill: Fill, care: Care) -> Result<Box<dyn Device>, NoDevice> {
    speaker(Connection::open()?, rate, fill, care)
}

fn speaker(mut server: Connection, rate: u32, fill: Fill, care: Care) -> Result<Box<dyn Device>, NoDevice> {
    let params = PlaybackStreamParams {
        sample_spec: sound(rate),
        channel_map: ChannelMap::stereo(),
        cvolume: Some(ChannelVolume::norm(2)),
        sink_name: Some(DEFAULT_SINK.to_owned()),
        buffer_attr: buffer(rate, WAITS.0),
        flags: StreamFlags { adjust_latency: true, ..StreamFlags::default() },
        ..PlaybackStreamParams::default()
    };
    let stream: CreatePlaybackStreamReply = server.ask(Command::CreatePlaybackStream(params)).map_err(bad)?;
    server.serve("speaker", move |server| {
        (care.prepare)();
        play(server, &stream, rate, fill, &care)
    })
}

/// Gives the server what it asks for.
fn play(
    server: &mut Connection,
    stream: &CreatePlaybackStreamReply,
    rate: u32,
    mut fill: Fill,
    care: &Care,
) -> Result<(), ProtocolError> {
    let frame = size_of::<Frame>();
    let (mut frames, mut sound, mut message) = (vec![[0.0; 2]; BLOCK], Vec::new(), Vec::new());
    let (mut wanted, mut waits) = (stream.requested_bytes as usize, WAITS.0);
    loop {
        while wanted >= frame {
            let part = &mut frames[..(wanted / frame).min(BLOCK)];
            fill(part);
            sound.clear();
            sound.extend(part.iter().flatten().flat_map(|v| v.to_le_bytes()));
            message.clear();
            write_memblock(&mut message, stream.channel, &sound, 0)?;
            server.to.write_all(&message)?;
            wanted -= sound.len();
        }
        if server.next()? != CONTROL {
            continue;
        }
        match server.command() {
            Some(Command::Request(r)) if r.channel == stream.channel => wanted += r.length as usize,
            Some(Command::Underflow(u)) if u.channel == stream.channel => {
                care.gaps.fetch_add(1, Ordering::Relaxed);
                // PipeWire waits for a whole turn now, but it does not ask when little is missing. Both would wait for ever.
                wanted += (rate * AFTER_GAP / 1000) as usize * frame;
                if waits < WAITS.1 {
                    waits = (2 * waits).min(WAITS.1);
                    server.tell(Command::SetPlaybackStreamBufferAttr(SetPlaybackStreamBufferAttrParams {
                        index: stream.channel,
                        buffer_attr: buffer(rate, waits),
                        adjust_latency: true,
                        early_requests: false,
                    }))?;
                }
            }
            Some(Command::PlaybackStreamKilled(_)) => return Ok(()),
            _ => {}
        }
    }
}

pub fn listen(rate: u32, mut hear: Hear) -> Result<Box<dyn Device>, NoDevice> {
    let mut server = Connection::open()?;
    let frame = size_of::<Frame>() as u32;
    let params = RecordStreamParams {
        sample_spec: sound(rate),
        channel_map: ChannelMap::stereo(),
        cvolume: Some(ChannelVolume::norm(2)),
        source_name: Some(DEFAULT_SOURCE.to_owned()),
        buffer_attr: BufferAttr { fragment_size: rate / PARTS * frame, ..BufferAttr::default() },
        flags: StreamFlags { adjust_latency: true, ..StreamFlags::default() },
        ..RecordStreamParams::default()
    };
    let stream: CreateRecordStreamReply = server.ask(Command::CreateRecordStream(params)).map_err(bad)?;
    server.serve("listener", move |server| {
        // The parts of the server can end in the middle of a frame.
        let (mut rest, mut frames): (Vec<u8>, Vec<Frame>) = Default::default();
        loop {
            match server.next()? {
                CONTROL => {
                    if matches!(server.command(), Some(Command::RecordStreamKilled(_))) {
                        return Ok(());
                    }
                }
                channel if channel == stream.channel => {
                    rest.extend_from_slice(&server.body);
                    let (whole, _) = rest.as_chunks::<8>();
                    let sample = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    frames.clear();
                    frames.extend(whole.iter().map(|b| [sample(&b[..4]), sample(&b[4..])]));
                    hear(&frames);
                    rest.drain(..frames.len() * frame as usize);
                }
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use pulseaudio::protocol::{Request, Underflow, read_command_message, write_reply_message};

    use super::*;

    const RATE: u32 = 48_000;

    /// The other end of the socket.
    struct Server(BufReader<UnixStream>);

    impl Server {
        fn answer<R: CommandReply>(&mut self, reply: &R) -> Command {
            let (number, command) = read_command_message(&mut self.0, MAX_VERSION).unwrap();
            write_reply_message(self.0.get_mut(), number, reply, MAX_VERSION).unwrap();
            command
        }

        fn say(&mut self, command: Command) {
            write_command_message(self.0.get_mut(), 0, &command, MAX_VERSION).unwrap();
        }

        /// The sound of the next message, as the first sample of each frame.
        fn hear(&mut self) -> Vec<f32> {
            let head = read_descriptor(&mut self.0).unwrap();
            assert_eq!(head.channel, 5);
            let mut sound = vec![0; head.length as usize];
            self.0.read_exact(&mut sound).unwrap();
            let frames = sound.as_chunks::<8>().0.iter();
            frames.map(|f| f32::from_le_bytes([f[0], f[1], f[2], f[3]])).collect()
        }
    }

    #[test]
    fn a_gap_makes_the_buffer_of_the_server_longer() {
        let (own, other) = UnixStream::pair().unwrap();
        other.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let run = std::thread::spawn(move || {
            let mut server = Server(BufReader::new(other));
            server.answer(&AuthReply { version: MAX_VERSION, ..AuthReply::default() });
            server.answer(&SetClientNameReply { client_id: 3 });
            let first = 960 * 8 + 80;
            let stream = CreatePlaybackStreamReply {
                channel: 5,
                requested_bytes: first,
                ..CreatePlaybackStreamReply::default()
            };
            let Command::CreatePlaybackStream(asked) = server.answer(&stream) else { panic!("no stream") };
            assert_eq!(asked.buffer_attr.target_length, 60 * 48 * 8);
            // It gets what it asks for, in one row.
            assert_eq!(server.hear().last(), Some(&959.0));
            assert_eq!(server.hear(), (960..970).map(|n| n as f32).collect::<Vec<_>>());
            server.say(Command::Request(Request { channel: 5, length: 16 }));
            assert_eq!(server.hear(), [970.0, 971.0]);
            server.say(Command::Underflow(Underflow { channel: 5, offset: 0 }));
            let (_, longer) = read_command_message(&mut server.0, MAX_VERSION).unwrap();
            let Command::SetPlaybackStreamBufferAttr(longer) = longer else { panic!("no longer buffer") };
            assert_eq!((longer.index, longer.buffer_attr.target_length), (5, 120 * 48 * 8));
            // The sound comes without a request.
            assert_eq!(server.hear(), (972..972 + 960).map(|n| n as f32).collect::<Vec<_>>());
            // It does not ask for more than that.
            server.say(Command::Underflow(Underflow { channel: 5, offset: 0 }));
            assert_eq!(server.hear().len(), 960);
            server.say(Command::Request(Request { channel: 5, length: 8 }));
            assert_eq!(server.hear(), [2892.0]);
            server.say(Command::PlaybackStreamKilled(5));
        });
        let gaps = Arc::new(AtomicU32::new(0));
        let (mut next, care) = (0.0, Care { gaps: gaps.clone(), ..Care::default() });
        let fill = move |out: &mut [Frame]| {
            for frame in out {
                *frame = [next, -1.0];
                next += 1.0;
            }
        };
        let speaker = speaker(Connection::over(own).unwrap(), RATE, Box::new(fill), care).unwrap();
        run.join().unwrap();
        while !speaker.is_lost() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(gaps.load(Ordering::Relaxed), 2);
    }
}
