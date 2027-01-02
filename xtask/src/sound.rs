//! Listens to the app `steady`, which plays four tones for as long as it runs, and counts the gaps in each one.
//!
//! PipeWire runs once more for this, with one sink that nobody hears, and all sound goes into memory only. A plain player has a
//! tone of its own. A gap in it is a fault of the sound server, and not of the app. A server without a right to go before other
//! programs has many of them on a busy computer.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const USAGE: &str =
    "cargo xtask sound APK --program FILE [--data FOLDER] [--seconds N] [--busy THREADS] [--late FRAMES | --others | --device FILE]
  APK        steady.apk, for the processor type of this computer
  --data     the data folder of the program, which has the platform files
  --seconds  how long it listens. The usual time is 60
  --busy     threads that work all the time beside the app. Usually there is none
  --late     machine code makes 512 or 1024 frames at once, and up to 25 ms too late
  --others   the tones come from SoundPool, MediaPlayer, and callbacks of machine code that ask Java code
  --device   the phone of this file: the app takes the rate and the turns that it says";

const RATE: usize = 48_000;
/// 2.5 ms. All tones have whole turns in it, so they do not disturb each other.
const WINDOW: usize = 120;
const TONES: [(&str, usize); 5] =
    [("AudioTrack", 400), ("AAudio", 1200), ("OpenSL ES", 2000), ("AAudio write", 3600), (PLAIN, 2800)];
const PLAIN: &str = "plain player";
/// The same tones of the activity `Others`.
const OTHERS: [&str; 5] = ["SoundPool", "AAudio with Java", "OpenSL ES with Java", "MediaPlayer", PLAIN];
/// The app and the player start in this time.
const START: Duration = Duration::from_secs(12);
/// Sound from before all tones play evenly, in windows.
const SETTLED: usize = 400;

struct Options {
    apk: PathBuf,
    program: PathBuf,
    data: Option<PathBuf>,
    seconds: u64,
    busy: usize,
    late: u64,
    others: bool,
    device: Option<PathBuf>,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let (mut apk, mut program, mut data, mut seconds, mut busy, mut late) = (None, None, None, 60, 0, 0);
        let (mut others, mut device) = (false, None);
        let mut rest = arguments.iter();
        while let Some(argument) = rest.next() {
            let mut value = || rest.next().ok_or_else(|| format!("{argument} needs a value\n{USAGE}"));
            let number = |text: &String| text.parse::<u64>().map_err(|e| format!("{argument}: {e}"));
            match argument.as_str() {
                "--program" => program = Some(PathBuf::from(value()?)),
                "--data" => data = Some(PathBuf::from(value()?)),
                "--seconds" => seconds = number(value()?)?,
                "--busy" => busy = number(value()?)? as usize,
                "--late" => late = number(value()?)?,
                "--others" => others = true,
                "--device" => device = Some(PathBuf::from(value()?)),
                _ if argument.starts_with('-') || apk.is_some() => {
                    return Err(format!("what is {argument}?\n{USAGE}"));
                }
                _ => apk = Some(PathBuf::from(argument)),
            }
        }
        let missing = |what: &str| format!("{what} is missing\n{USAGE}");
        Ok(Self {
            apk: apk.ok_or_else(|| missing("APK"))?,
            program: program.ok_or_else(|| missing("--program"))?,
            data,
            seconds,
            busy,
            late,
            others,
            device,
        })
    }
}

/// A program that ends with this.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The folder of the sound server.
struct Place(PathBuf);

impl Place {
    fn new() -> Result<Place, String> {
        let place = Place(PathBuf::from(format!("/dev/shm/bareapk-sound-{}", std::process::id())));
        place.file(
            "config/pipewire/pipewire.conf.d/sink.conf",
            "context.objects = [ { factory = adapter args = { factory.name = support.null-audio-sink \
             node.name = \"nobody\" media.class = Audio/Sink object.linger = true \
             audio.position = [ FL FR ] } } ]\n",
        )?;
        let none = ["alsa", "alsa-midi", "bluez", "bluez-midi", "v4l2", "libcamera"]
            .map(|what| format!("monitor.{what} = disabled"))
            .join(" ");
        place.file(
            "config/wireplumber/wireplumber.conf.d/none.conf",
            format!(
                "wireplumber.profiles = {{ main = {{ {none} hardware.audio = disabled \
                 hardware.bluetooth = disabled hardware.video-capture = disabled }} }}\n"
            ),
        )?;
        std::fs::create_dir_all(place.0.join("run")).map_err(|e| place.fault(&e))?;
        Ok(place)
    }

    fn fault(&self, error: &std::io::Error) -> String {
        format!("{}: {error}", self.0.display())
    }

    fn file(&self, name: &str, text: impl AsRef<[u8]>) -> Result<PathBuf, String> {
        let path = self.0.join(name);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| self.fault(&e))?;
        }
        std::fs::write(&path, text).map_err(|e| self.fault(&e))?;
        Ok(path)
    }

    /// Starts a program that finds only the sound server of this folder. What it writes goes into the files `name.out` and
    /// `name.log`.
    fn start(&self, program: &Path, arguments: &[&str], input: Stdio, name: &str) -> Result<Running, String> {
        let failed = |e: std::io::Error| format!("cannot start {}: {e}", program.display());
        let create = |end| std::fs::File::create(self.0.join(format!("{name}.{end}"))).map_err(failed);
        Command::new(program)
            .args(arguments)
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("PULSE_SERVER")
            .stdin(input)
            .stdout(create("out")?)
            .stderr(create("log")?)
            .spawn()
            .map(Running)
            .map_err(failed)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // It is in memory. What stays there goes with the next start of the computer.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Threads that take all of the processor time that they get.
struct Busy(Arc<AtomicBool>);

impl Busy {
    fn new(threads: usize) -> Busy {
        let over = Arc::new(AtomicBool::new(false));
        for _ in 0..threads {
            let over = over.clone();
            std::thread::spawn(move || {
                let mut n = 1u64;
                while !over.load(Ordering::Relaxed) {
                    n = std::hint::black_box(n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
                }
            });
        }
        Busy(over)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn run(arguments: &[String]) -> Result<(), String> {
    let options = Options::parse(arguments)?;
    let place = Place::new()?;
    let all = START + Duration::from_secs(options.seconds);
    let tone: Vec<u8> = (0..RATE * (all.as_secs() as usize + 10))
        .flat_map(|n| [angle(TONES[4].1, n).sin() as f32 * 0.18; 2])
        .flat_map(f32::to_le_bytes)
        .collect();
    let tone = place.file("tone", tone)?;
    let tone = std::fs::File::open(&tone).map_err(|e| place.fault(&e))?;
    let path = |p: &Path| p.to_str().map(str::to_owned).ok_or("a path is no UTF-8 text");
    let pause = || std::thread::sleep(Duration::from_secs(1));

    let mut running = vec![place.start(Path::new("pipewire"), &[], Stdio::null(), "pipewire")?];
    pause();
    for name in ["pipewire-pulse", "wireplumber"] {
        running.push(place.start(Path::new(name), &[], Stdio::null(), name)?);
    }
    pause();
    // Raw sound goes through the pipes of the program.
    let raw = ["--target", "nobody", "--raw", "--rate", "48000", "--channels", "2", "--format", "f32"];
    // The recorder must not make gaps of its own. Some users may not let a program go first, and then both are as all others.
    let first = ["chrt", "-f", "60"];
    let may = Command::new(first[0]).args(&first[1..]).arg("true").status().is_ok_and(|s| s.success());
    let cat = |more: &[&str], input, name| {
        let words = [if may { &first[..] } else { &[] }, &["pw-cat"], more, &raw, &["-"]].concat();
        place.start(Path::new(words[0]), &words[1..], input, name)
    };
    let listen = ["--record", "--properties", "{ stream.capture.sink = true }"];
    running.push(cat(&listen, Stdio::null(), "heard")?);
    running.push(cat(&["--playback"], tone.into(), "plain")?);
    let (data, apk) = (options.data.as_deref().map(path).transpose()?, path(&options.apk)?);
    let mut words = Vec::new();
    if let Some(data) = &data {
        words.extend(["--data", data]);
    }
    words.extend(["run", "--offline", "--headless", "--sound", "--log", "info"]);
    let device = options.device.as_deref().map(path).transpose()?;
    if let Some(device) = &device {
        words.extend(["--device", device]);
    }
    let activity = match options.late {
        0 if options.others => "com.bareapk.steady.Others".to_owned(),
        0 if options.device.is_some() => "com.bareapk.steady.OfPhone".to_owned(),
        0 => "com.bareapk.steady.Endless".to_owned(),
        frames => format!("com.bareapk.steady.Late{frames}"),
    };
    words.extend(["--activity", &activity, &apk]);
    running.push(place.start(&options.program, &words, Stdio::null(), "app")?);
    std::thread::sleep(START);
    let busy = Busy::new(options.busy);
    std::thread::sleep(all - START);
    drop(busy);
    while let Some(last) = running.pop() {
        drop(last);
    }

    let result = look_at(&place.0.join("heard.out"), &options);
    if result.is_err() {
        for log in ["app.out", "app.log", "heard.log", "plain.log", "pipewire.log"] {
            let text = std::fs::read_to_string(place.0.join(log)).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            eprintln!("{log}:\n{}", lines[lines.len().saturating_sub(12)..].join("\n"));
        }
    }
    result
}

fn look_at(record: &Path, options: &Options) -> Result<(), String> {
    let sound = std::fs::read(record).map_err(|e| format!("nothing was recorded: {e}"))?;
    let frames = sound.as_chunks::<8>().0.iter();
    let left: Vec<f32> = frames.map(|f| f32::from_le_bytes([f[0], f[1], f[2], f[3]])).collect();
    let names = if options.others { OTHERS } else { TONES.map(|(name, _)| name) };
    judge(&left, options.seconds as usize, names)
}

fn angle(hertz: usize, at: usize) -> f64 {
    (at * hertz % RATE) as f64 / RATE as f64 * std::f64::consts::TAU
}

/// How loud a tone is in each window, and its phase there.
fn follow(sound: &[f32], hertz: usize) -> Vec<(f64, f64)> {
    let waves: Vec<(f64, f64)> = (0..WINDOW).map(|n| angle(hertz, n).sin_cos()).collect();
    let part = 2.0 / WINDOW as f64;
    sound
        .as_chunks::<WINDOW>()
        .0
        .iter()
        .map(|window| {
            let (a, b) = window.iter().zip(&waves).fold((0.0, 0.0), |(a, b), (v, w)| {
                (a + f64::from(*v) * w.0 * part, b + f64::from(*v) * w.1 * part)
            });
            (a.hypot(b), b.atan2(a))
        })
        .collect()
}

/// A place where a tone was not as it must be. Both numbers count windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gap {
    at: usize,
    /// Zero when a part of the sound is missing, without a silence.
    length: usize,
}

fn gaps(tone: &[(f64, f64)]) -> Vec<Gap> {
    let mut levels: Vec<f64> = tone.iter().map(|w| w.0).collect();
    levels.sort_by(f64::total_cmp);
    let usual = levels.get(levels.len() / 2).copied().unwrap_or_default();
    let is_whole = |at: usize| tone.get(at).is_some_and(|w| (w.0 / usual - 1.0).abs() < 0.2);
    let (mut found, mut at) = (Vec::new(), 1);
    while at < tone.len() {
        if !is_whole(at) {
            let length = (at..tone.len()).take_while(|n| !is_whole(*n)).count();
            found.push(Gap { at, length });
            // The phase behind a gap is another one.
            at += length + 1;
            continue;
        }
        let change = (tone[at].1 - tone[at - 1].1).abs();
        if is_whole(at - 1) && change.min(std::f64::consts::TAU - change) > 0.3 {
            found.push(Gap { at, length: 0 });
        }
        at += 1;
    }
    found
}

fn judge(sound: &[f32], seconds: usize, names: [&str; 5]) -> Result<(), String> {
    let tones: [_; 5] = std::array::from_fn(|i| (names[i], follow(sound, TONES[i].1)));
    let plays = |at: usize| tones.iter().all(|(_, tone)| tone.get(at).is_some_and(|w| w.0 > 0.1));
    let windows = tones[0].1.len();
    let start = (0..windows).find(|at| (*at..at + SETTLED).all(plays));
    let start = start.ok_or("not all tones have played")? + SETTLED;
    let end = (start + seconds * RATE / WINDOW).min(windows.saturating_sub(SETTLED));
    if end <= start {
        return Err("the tones came too late".into());
    }
    let second = |windows: usize| windows as f64 * WINDOW as f64 / RATE as f64;
    println!("{:.1} s of sound", second(end - start));
    let all = tones.map(|(name, tone)| (name, gaps(&tone[start..end])));
    let plain = all[4].1.clone();
    let of_server =
        |g: &Gap| plain.iter().any(|p| g.at <= p.at + p.length + 2 && p.at <= g.at + g.length + 2);
    let mut faults = 0;
    for (name, gaps) in &all {
        let (server, own): (Vec<Gap>, Vec<Gap>) = gaps.iter().partition(|g| *name != PLAIN && of_server(g));
        let list: Vec<String> = own
            .iter()
            .map(|g| format!("{:.1} s: {:.1} ms", second(g.at), second(g.length) * 1000.0))
            .collect();
        println!(
            "{name}: {} gaps, and {} of the sound server. {}",
            own.len(),
            server.len(),
            list[..list.len().min(12)].join(", ")
        );
        if *name != PLAIN {
            faults += own.len();
        }
    }
    if faults > 0 { Err(format!("{faults} gaps")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_and_jumps_are_found() {
        let tone = |hertz, from: usize| (0..RATE).map(move |n| 0.18 * angle(hertz, n + from).sin() as f32);
        let mut sound: Vec<f32> = tone(400, 0).zip(tone(2000, 7)).map(|(a, b)| a + b).collect();
        assert!(gaps(&follow(&sound, 400)).is_empty());
        sound[12_000..12_480].iter_mut().zip(tone(2000, 12_007)).for_each(|(v, other)| *v = other);
        assert_eq!(gaps(&follow(&sound, 400)), [Gap { at: 100, length: 4 }]);
        assert!(gaps(&follow(&sound, 2000)).is_empty());
        // 1 ms is missing.
        sound.drain(24_000..24_048);
        assert_eq!(gaps(&follow(&sound, 400))[1], Gap { at: 200, length: 0 });
    }
}
