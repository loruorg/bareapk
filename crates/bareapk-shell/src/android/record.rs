//! `screenrecord`: a film of what the app shows, until somebody ends it.

use std::time::{Duration, Instant};

use bareapk_control::{Reply, Request};
use bareapk_os::Fd;
use bareapk_os::abi::{O_CREAT, O_RDWR, O_TRUNC};

use super::{ask, screen};
use crate::device::{Film, FilmSize};
use crate::io::Done;
use crate::options::Options;
use crate::run::Env;

const HELP: &str = "Usage: screenrecord [options] <filename>

Records the screen until Ctrl-C or until the time is over. The format is MP4 with H.264, without sound.

Options:
--size WIDTHxHEIGHT      the size of the film, usually that of the screen
--bit-rate RATE          bits in a second, such as 4000000 or 4M. Usually 20M
--time-limit TIME        seconds, usually 180. 0 is no limit
--output-format FORMAT   mp4, or h264 for the stream alone, which can go to -
--verbose                tells more
";

/// Time between two looks at the screen.
const STEP: Duration = Duration::from_millis(50);
/// A picture that does not change comes again after this time, for players that show nothing in a gap.
const LONGEST: Duration = Duration::from_secs(1);
/// Bits in a second without a wish.
const BITS: u32 = 20_000_000;
/// Seconds without a wish.
const LIMIT: u64 = 180;

/// `4000000` or `4M`.
fn bits(text: &str) -> Option<u32> {
    let millions = text.strip_suffix(['M', 'm']);
    let number: f64 = millions.unwrap_or(text).parse().ok()?;
    let number = if millions.is_some() { number * 1e6 } else { number };
    (100_000.0..=200_000_000.0).contains(&number).then_some(number as u32)
}

fn size(text: &str) -> Option<(u32, u32)> {
    let (width, height) = text.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?)).filter(|(w, h)| *w > 0 && *h > 0)
}

struct Recorder {
    film: Box<dyn Film>,
    begin: Instant,
    /// The last picture with its size, and when it went into the film.
    last: Option<(u32, u32, Vec<u8>, Duration)>,
}

impl Recorder {
    /// Takes what the screen shows now, if it is new. The result is a part of the stream.
    fn look(&mut self, env: &Env, is_last: bool) -> Result<Vec<u8>, String> {
        let now = self.begin.elapsed();
        let (width, height, pixels) = match ask(env, Request::Screenshot { raw: true, hide_secure: true }) {
            Ok((Reply::Screenshot { width, height, .. }, pixels)) => (width, height, pixels.to_vec()),
            Ok(_) => return Ok(Vec::new()),
            // An app that has ended shows nothing. The film ends with its last picture.
            Err(_) if self.last.is_some() => return Ok(Vec::new()),
            Err(e) => return Err(e.message),
        };
        let is_same = self.last.as_ref().is_some_and(|(w, h, old, time)| {
            (*w, *h) == (width, height) && *old == pixels && now - *time < LONGEST
        });
        if is_same && !is_last {
            return Ok(Vec::new());
        }
        self.last = Some((width, height, pixels.clone(), now));
        self.film.add(width, height, pixels, now.as_micros() as i64)
    }
}

pub(super) fn record(env: &mut Env, arguments: &[String]) -> Done {
    let long = [
        ("size", 's'),
        ("bit-rate", 'b'),
        ("time-limit", 't'),
        ("output-format", 'f'),
        ("display-id", 'd'),
        ("verbose", 'v'),
        ("bugreport", 'u'),
        ("help", 'h'),
    ];
    let options = Options::read(env, "screenrecord", arguments, "s:b:t:f:d:vuh", &long)?;
    if options.has('h') {
        return env.print(HELP).map(|()| 0);
    }
    let [path] = &options.rest[..] else {
        return env.fail(2, "Must specify output file (see --help).");
    };
    let is_stream = match options.value('f') {
        None | Some("mp4") => false,
        Some("h264") => true,
        Some(other) => return env.fail(2, format!("Unknown format '{other}'")),
    };
    if path == "-" && !is_stream {
        return env.fail(1, "ERROR: Can only output raw format to stdout");
    }
    let Some(bits) = options.value('b').map_or(Some(BITS), bits) else {
        return env.fail(2, "Invalid bit rate, must be in range [100000,200000000]");
    };
    let Some(limit) = options.value('t').map_or(Some(LIMIT), |t| t.parse().ok()) else {
        return env.fail(2, "Time limit must be a number of seconds");
    };
    let shown = screen::info(env).map(|info| (info.width, info.height));
    let Some((width, height)) = options.value('s').map_or(shown, size) else {
        return env
            .fail(2, format!("Invalid size '{}', must be width x height", options.value('s').unwrap_or("")));
    };
    // The encoder takes only even sizes.
    let size = FilmSize { width: (width & !1).max(2), height: (height & !1).max(2), bits };

    let mut file = None;
    if path != "-" {
        match env.os().open(env.path(path), O_RDWR | O_CREAT | O_TRUNC, 0o660) {
            Ok(fd) => file = Some(fd),
            Err(e) => return env.fail(1, format!("ERROR: couldn't open file: {path}: {}", e.message())),
        }
    }
    let done = make(env, arguments, size, limit, file, is_stream);
    if let Some(fd) = file {
        // The film has written everything, and has told of its errors.
        let _ = env.os().close(fd);
    }
    match done {
        Ok(()) => Ok(0),
        Err(why) => env.fail(1, format!("ERROR: {why}")),
    }
}

/// Makes the film until the time is over, a signal comes, or the one who asked has gone away.
fn make(
    env: &Env,
    arguments: &[String],
    size: FilmSize,
    limit: u64,
    file: Option<Fd>,
    is_stream: bool,
) -> Result<(), String> {
    let running = env.device.tasks().begin(env.os().getpid(), env.user.uid, "screenrecord", arguments);
    let film = env.device.film(size, file.filter(|_| !is_stream))?;
    let mut recorder = Recorder { film, begin: Instant::now(), last: None };
    let limit = if limit == 0 { Duration::MAX } else { Duration::from_secs(limit) };
    loop {
        let is_last = running.is_over() || env.check().is_err() || recorder.begin.elapsed() >= limit;
        let start = Instant::now();
        let part = recorder.look(env, is_last)?;
        if !part.is_empty() {
            let is_written = match file {
                Some(fd) => write(env, fd, &part),
                None => env.print(&part).is_ok(),
            };
            if !is_written {
                break;
            }
        }
        if is_last {
            break;
        }
        std::thread::sleep(STEP.saturating_sub(start.elapsed()));
    }
    recorder.film.finish()
}

fn write(env: &Env, fd: Fd, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        match env.os().write(fd, data) {
            Ok(count) if count > 0 => data = &data[count.min(data.len())..],
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes_and_rates() {
        assert_eq!(bits("4M"), Some(4_000_000));
        assert_eq!(bits("100000"), Some(100_000));
        assert_eq!(bits("5"), None);
        assert_eq!(size("720x1280"), Some((720, 1280)));
        assert_eq!(size("720"), None);
    }
}
