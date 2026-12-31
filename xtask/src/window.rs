//! Uses an app in a window as a person does, on each desk of this computer: a tap, the key to go back, a new size, and the button
//! that closes the window.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use bareapk_desk::{Desk, Picture, Window, desks, wait_for};

const USAGE: &str =
    "cargo xtask window APK --title NAME --program FILE [--data FOLDER] [--out FOLDER] [--tap X,Y] [--private]
  APK      an app that shows something else after a tap
  --title  what the title bar shows when the app runs
  --data   the data folder of the program, which has the platform files
  --out    gets the pictures and the output of the program. The usual folder is target/window
  --tap    a place in the window, in pixels. The usual one is 150,150
  --private  takes pictures of the window only, and none of the rest of the screen";

/// Pictures are the same when at most so many of 1000 pixels are different.
const SAME: usize = 5;
const NEW_SIZE: (u32, u32) = (600, 500);

struct Options {
    apk: PathBuf,
    title: String,
    program: PathBuf,
    data: Option<PathBuf>,
    out: PathBuf,
    tap: (i32, i32),
    private: bool,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let (mut apk, mut title, mut program, mut data) = (None, None, None, None);
        let (mut out, mut tap, mut private) = (PathBuf::from("target/window"), (150, 150), false);
        let mut rest = arguments.iter();
        while let Some(argument) = rest.next() {
            let mut value = || rest.next().ok_or_else(|| format!("{argument} needs a value\n{USAGE}"));
            match argument.as_str() {
                "--title" => title = Some(value()?.clone()),
                "--program" => program = Some(PathBuf::from(value()?)),
                "--data" => data = Some(PathBuf::from(value()?)),
                "--out" => out = PathBuf::from(value()?),
                "--tap" => {
                    let place =
                        value()?.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
                    tap = place.ok_or("--tap needs two numbers, for example 150,150")?;
                }
                "--private" => private = true,
                _ if argument.starts_with('-') || apk.is_some() => {
                    return Err(format!("what is {argument}?\n{USAGE}"));
                }
                _ => apk = Some(PathBuf::from(argument)),
            }
        }
        let missing = |what: &str| format!("{what} is missing\n{USAGE}");
        Ok(Self {
            apk: apk.ok_or_else(|| missing("APK"))?,
            title: title.ok_or_else(|| missing("--title"))?,
            program: program.ok_or_else(|| missing("--program"))?,
            data,
            out,
            tap,
            private,
        })
    }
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

pub fn run(arguments: &[String]) -> Result<(), String> {
    let options = Options::parse(arguments)?;
    std::fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let (mut used, mut faults) = (0, Vec::new());
    for desk in desks() {
        let desk = match desk {
            Ok(desk) => desk,
            Err(reason) => {
                println!("skipped: {reason}");
                continue;
            }
        };
        used += 1;
        match visit(&options, &*desk) {
            Ok(()) => println!("{}: ok", desk.name()),
            Err(fault) => {
                // Shows what was in the way.
                let _ = screen(&options, &*desk).map(|screen| save(&options, &*desk, "fault", &screen));
                faults.push(format!("{}: {fault}", desk.name()));
            }
        }
    }
    if used == 0 {
        return Err("no window can open on this computer".to_owned());
    }
    if faults.is_empty() { Ok(()) } else { Err(faults.join("\n")) }
}

fn path(options: &Options, desk: &dyn Desk, end: &str) -> PathBuf {
    options.out.join(format!("window-{}{end}", desk.name()))
}

/// All that the screen shows. None when nobody may see it.
fn screen(options: &Options, desk: &dyn Desk) -> Option<Picture> {
    (!options.private).then(|| desk.screen())?
}

fn save(options: &Options, desk: &dyn Desk, name: &str, picture: &Picture) -> Result<(), String> {
    picture.save(&path(options, desk, &format!("-{name}.png")))
}

fn start(options: &Options, desk: &dyn Desk, output: &Path) -> Result<Running, String> {
    let failed = |error: std::io::Error| format!("cannot start {}: {error}", options.program.display());
    let output = File::create(output).map_err(failed)?;
    let mut command = Command::new(&options.program);
    if let Some(data) = &options.data {
        command.arg("--data").arg(data);
    }
    command.args(["run", "--offline", "--mute"]).arg(&options.apk);
    command.stdin(Stdio::null()).stdout(output.try_clone().map_err(failed)?).stderr(output);
    desk.aim(&mut command);
    command.spawn().map(Running).map_err(failed)
}

/// Waits for a picture that is wanted and stays the same for a moment.
fn wait_for_picture(
    what: &str,
    window: &dyn Window,
    is_wanted: impl Fn(&Picture) -> bool,
) -> Result<Picture, String> {
    let mut last = None;
    wait_for(what, || {
        std::thread::sleep(Duration::from_millis(200));
        let picture = window.picture()?;
        let stays = last.as_ref().is_some_and(|last| picture.difference(last) == 0);
        last = Some(picture.clone());
        (stays && is_wanted(&picture)).then_some(picture)
    })
}

fn has_content(picture: &Picture) -> bool {
    let first = picture.pixels.first();
    let count = picture.pixels.iter().filter(|pixel| Some(*pixel) != first).count();
    count * 1000 / picture.pixels.len().max(1) > SAME
}

fn visit(options: &Options, desk: &dyn Desk) -> Result<(), String> {
    let output = path(options, desk, ".txt");
    let mut program = start(options, desk, &output)?;
    let result = use_window(options, desk, &mut program.0);
    result.map_err(|fault| match std::fs::read_to_string(&output) {
        Ok(text) if !text.trim().is_empty() => format!("{fault}\nThe program wrote:\n{}", text.trim_end()),
        _ => fault,
    })
}

fn use_window(options: &Options, desk: &dyn Desk, program: &mut Child) -> Result<(), String> {
    let window =
        wait_for(&format!("a window with the title {:?}", options.title), || match program.try_wait() {
            Ok(None) => desk.window(&options.title).map(Ok),
            ended => Some(Err(format!("the program has ended before its window came: {ended:?}"))),
        })??;
    let window = &*window;
    let first = wait_for_picture("the first picture", window, has_content)?;
    save(options, desk, "1-start", &first)?;
    if let Some(screen) = screen(options, desk) {
        save(options, desk, "screen", &screen)?;
    }

    window.click(options.tap.0, options.tap.1);
    let next = wait_for_picture("another picture after the tap", window, |p| p.difference(&first) > SAME)?;
    save(options, desk, "2-tap", &next)?;
    window.press_escape();
    let back = wait_for_picture("the first picture after Esc", window, |p| p.difference(&first) <= SAME)?;
    save(options, desk, "3-back", &back)?;

    window.resize(NEW_SIZE.0, NEW_SIZE.1);
    let resized = wait_for_picture("a picture in the new size", window, |picture| {
        let wrong = picture.width.abs_diff(NEW_SIZE.0).max(picture.height.abs_diff(NEW_SIZE.1));
        wrong <= 8 && has_content(picture)
    })?;
    save(options, desk, "4-size", &resized)?;

    window.close();
    let code = wait_for("the end of the program", || program.try_wait().transpose())?;
    let code = code.map_err(|e| format!("the program is lost: {e}"))?;
    if code.success() { Ok(()) } else { Err(format!("the program ended with {code}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let parse = |text: &str| Options::parse(&text.split(' ').map(str::to_owned).collect::<Vec<_>>());
        let options = parse("a.apk --title A --program b --tap 3,-4 --private").ok().unwrap();
        assert_eq!((options.apk, options.tap, options.data), (PathBuf::from("a.apk"), (3, -4), None));
        assert!(options.private);
        for wrong in
            ["--title A --program b", "a.apk --program b", "a.apk b.apk", "a.apk --tap 3", "a.apk --out"]
        {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }
}
