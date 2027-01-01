//! How even an app moves in a window, and how long it takes from a click to the picture that shows it. A film of the screen has
//! each picture with its time. On Linux a compositor of its own gives the window a screen that nobody sees.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use bareapk_desk::{Desk, Screen, Shot, Window, count, pace, rank, wait_for};

const USAGE: &str =
    "cargo xtask smooth APK --title NAME --program FILE [--data FOLDER] [--rate N] [--size WxH] [--x11] [--card]
                  [--seconds N] [--warm N] [--tap X,Y] [--counter] [--clicks N] [--click X,Y] [--mark X,Y]
                  [--picture FILE] [-- ARGUMENT...]
  APK        an app that moves all the time, or with --clicks one that shows something else after each click
  --title    what the title bar shows when the app runs
  --data     the data folder of the program, which has the platform files
  --rate     refreshes of the screen in a second. The usual number is 60
  --size     pixels of the screen, or of the window on a desktop. The usual size is 800x900
  --x11      the window uses X11 and not Wayland
  --card     the graphics card puts the windows together, and programs can show its pictures
  --seconds  how long the film is. The usual time is 8
  --warm     how long the app runs before that. The usual time is 6
  --tap      a click before the film, in hundredths of the window. There can be several, two seconds apart
  --counter  the app is `even` of tests/fixtures/apps, which draws the number of each picture
  --clicks   how many clicks are measured. Without it there are none
  --click    the place of the click, in hundredths of the window. The usual one is 50,80
  --mark     a place that looks different after each click, in hundredths. The usual one is 50,40
  --picture  a file for the last picture, as PNG
  --         what follows goes to the program, for example --software-graphics";

/// A place counts as different when its light has changed by this much.
const CHANGE: u8 = 24;

pub struct Options {
    apk: PathBuf,
    title: String,
    program: PathBuf,
    data: Option<PathBuf>,
    screen: Screen,
    film: Duration,
    warm: Duration,
    taps: Vec<(f32, f32)>,
    counter: bool,
    clicks: u32,
    click: (f32, f32),
    mark: (f32, f32),
    picture: Option<PathBuf>,
    more: Vec<String>,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let (mut apk, mut title, mut program) = (None, None, None);
        let screen = Screen { width: 800, height: 900, rate: 60, x11: false, card: false };
        let mut own = Self {
            apk: PathBuf::new(),
            title: String::new(),
            program: PathBuf::new(),
            data: None,
            screen,
            film: Duration::from_secs(8),
            warm: Duration::from_secs(6),
            taps: Vec::new(),
            counter: false,
            clicks: 0,
            click: (0.5, 0.8),
            mark: (0.5, 0.4),
            picture: None,
            more: Vec::new(),
        };
        let pair = |text: &str, mark: char| -> Option<(u32, u32)> {
            let (a, b) = text.split_once(mark)?;
            Some((a.parse().ok()?, b.parse().ok()?))
        };
        let mut rest = arguments.iter();
        while let Some(argument) = rest.next() {
            let mut value = || rest.next().ok_or_else(|| format!("{argument} needs a value\n{USAGE}"));
            let wrong = || format!("{argument} needs another value\n{USAGE}");
            let number = |text: &String| text.parse::<u32>().map_err(|_| wrong());
            let place = |text: &String| {
                let (x, y) = pair(text, ',').ok_or_else(wrong)?;
                Ok::<_, String>((x as f32 / 100.0, y as f32 / 100.0))
            };
            match argument.as_str() {
                "--title" => title = Some(value()?.clone()),
                "--program" => program = Some(PathBuf::from(value()?)),
                "--data" => own.data = Some(PathBuf::from(value()?)),
                "--rate" => own.screen.rate = number(value()?)?.clamp(1, 1000),
                "--size" => {
                    (own.screen.width, own.screen.height) = pair(value()?, 'x').ok_or_else(wrong)?;
                }
                "--x11" => own.screen.x11 = true,
                "--card" => own.screen.card = true,
                "--seconds" => own.film = Duration::from_secs(number(value()?)?.into()),
                "--warm" => own.warm = Duration::from_secs(number(value()?)?.into()),
                "--tap" => own.taps.push(place(value()?)?),
                "--counter" => own.counter = true,
                "--clicks" => own.clicks = number(value()?)?,
                "--click" => own.click = place(value()?)?,
                "--mark" => own.mark = place(value()?)?,
                "--picture" => own.picture = Some(PathBuf::from(value()?)),
                "--" => own.more = rest.by_ref().cloned().collect(),
                _ if argument.starts_with('-') || apk.is_some() => {
                    return Err(format!("what is {argument}?\n{USAGE}"));
                }
                _ => apk = Some(PathBuf::from(argument)),
            }
        }
        let missing = |what: &str| format!("{what} is missing\n{USAGE}");
        own.apk = apk.ok_or_else(|| missing("APK"))?;
        own.title = title.ok_or_else(|| missing("--title"))?;
        own.program = program.ok_or_else(|| missing("--program"))?;
        Ok(own)
    }
}

fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// A screen of its own that nobody sees.
#[cfg(target_os = "linux")]
fn open(screen: Screen) -> Result<Box<dyn Desk>, String> {
    bareapk_desk::open_screen(screen)
}

/// There is only the desktop of the user.
#[cfg(not(target_os = "linux"))]
fn open(_: Screen) -> Result<Box<dyn Desk>, String> {
    bareapk_desk::desks().swap_remove(0)
}

/// Stops the program when a step fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn click(o: &Options, window: &dyn Window, (x, y): (f32, f32)) {
    let (width, height) = window.size().unwrap_or((o.screen.width, o.screen.height));
    window.click((width as f32 * x) as i32, (height as f32 * y) as i32);
}

/// The time from each click to the first picture that shows it.
fn clicks(o: &Options, window: &dyn Window, film: &mut dyn FnMut() -> Vec<Shot>) -> Vec<Duration> {
    let mut answers = Vec::new();
    let mut light = None;
    for round in 0..o.clicks {
        // Another part of a refresh each time.
        std::thread::sleep(Duration::from_micros(400_000 + u64::from(round) * 3_700));
        light = film().last().map(|s| s.light(o.mark.0, o.mark.1)).or(light);
        click(o, window, o.click);
        std::thread::sleep(Duration::from_millis(300));
        let (Some(begin), shots) = (window.clicked(), film()) else { continue };
        let is_new = |s: &&Shot| {
            s.at >= begin && light.is_none_or(|l| s.light(o.mark.0, o.mark.1).abs_diff(l) > CHANGE)
        };
        answers.extend(shots.iter().find(is_new).map(|s| s.at - begin));
        light = shots.last().map(|s| s.light(o.mark.0, o.mark.1)).or(light);
    }
    answers.sort();
    answers
}

pub fn run(arguments: &[String]) -> Result<(), String> {
    let o = Options::parse(arguments)?;
    let desk = open(o.screen)?;
    let failed = |error: std::io::Error| format!("cannot start {}: {error}", o.program.display());
    let mut command = Command::new(&o.program);
    if let Some(data) = &o.data {
        command.arg("--data").arg(data);
    }
    command.args(["run", "--offline", "--mute"]).args(&o.more).arg(&o.apk);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit());
    desk.aim(&mut command);
    let _program = command.spawn().map(Running).map_err(failed)?;
    let window = wait_for("the window of the app", || desk.window(&o.title))?;
    if cfg!(not(target_os = "linux")) {
        window.resize(o.screen.width, o.screen.height);
        std::thread::sleep(Duration::from_secs(1));
    }
    let mut film = window.film().ok_or("this desk gives no film")?;
    std::thread::sleep(o.warm);
    for tap in &o.taps {
        click(&o, &*window, *tap);
        std::thread::sleep(Duration::from_secs(2));
    }
    film();
    let rate = desk.rate().unwrap_or(o.screen.rate);
    let (width, height) = window.size().unwrap_or_default();
    println!("{} {rate} Hz, {width}x{height}", desk.name());
    if !o.film.is_zero() {
        std::thread::sleep(o.film);
        let shots = film();
        match pace(&shots, rate) {
            Some(p) => println!(
                "  {} pictures, {} uneven. Refreshes that they stayed: 1: {}, 2: {}, 3: {}, more: {}. Median {:.1} ms, \
                 99 % {:.1} ms",
                p.pictures,
                p.uneven,
                p.steps[0],
                p.steps[1],
                p.steps[2],
                p.steps[3],
                milliseconds(p.median),
                milliseconds(p.late)
            ),
            None => println!("  the screen has not changed"),
        }
        if o.counter {
            let seen = count(&shots, rate).ok_or("the app has not drawn the numbers of its pictures")?;
            println!("  drawn {}, doubled {}, lost {}", seen.drawn, seen.doubled, seen.lost);
        }
    }
    if o.clicks > 0 {
        let answers = clicks(&o, &*window, &mut *film);
        println!(
            "  click to picture: median {:.1} ms, 90 % {:.1} ms, {} of {} clicks seen",
            milliseconds(rank(&answers, 0.5)),
            milliseconds(rank(&answers, 0.9)),
            answers.len(),
            o.clicks
        );
    }
    if let (Some(file), Some(picture)) = (&o.picture, desk.screen()) {
        picture.save(file)?;
    }
    Ok(())
}
