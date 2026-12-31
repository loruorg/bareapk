//! What happens when a file that makes starts faster is broken.
//!
//! A session maps images and machine code that an earlier one has left. To check all their bytes takes longer than a start, and
//! a session with a wrong one can die in its first moments. All later ones would die in the same way.
//!
//! So a session is on trial for its first seconds. It holds a file that says what it uses. When its process dies, the file stays
//! without its lock, and the next session of the app finds it. That one goes without what can be the reason:
//!
//! 1. A session with the image of the app has died. The image goes, and the next ones have only the start image.
//! 2. A session with only the start image has died. The next one has no image. If it is good, the start image goes.
//! 3. A session without images has died. Then the app itself is the reason, and the start image is used again.
//!
//! After good sessions the app gets a new image. Each time that this fails, the wait for the next one is longer.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bareapk_mem::Rest;
use bareapk_os::{patiently, work_behind};
use parking_lot::Mutex;

/// A session that lives for so long has used all parts of its images that each start needs.
const TRIAL: Duration = Duration::from_secs(10);
/// The end of the name of a file that a session on trial holds.
const RUN: &str = "run";
/// Sessions of one app that are on trial at the same time.
const MOST: u32 = 256;
/// The file with the [`Doubt`].
const DOUBT: &str = "doubt";
/// Another program makes other images, so the doubt is only about those of this one.
const PROGRAM: &str = env!("CARGO_PKG_VERSION");
/// The ends of the names of all files that belong to the image of an app. The lock of the maker stays.
const OF_APP: &[&str] = &["classes", "new", "code", "plan", "pages"];
/// Without this file nobody uses the others that belong to a start image.
const OF_PLATFORM: &[&str] = &["image"];

/// Which files of earlier sessions a session uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Uses {
    Nothing,
    /// The start image with its machine code.
    Platform,
    /// The image of the app with its machine code, too.
    All,
}

impl Uses {
    const ALL: [Uses; 3] = [Uses::Nothing, Uses::Platform, Uses::All];

    fn name(self) -> &'static str {
        match self {
            Uses::Nothing => "nothing",
            Uses::Platform => "platform",
            Uses::All => "all",
        }
    }

    fn of(name: &str) -> Option<Uses> {
        Uses::ALL.into_iter().find(|uses| uses.name() == name)
    }
}

/// What the next session of an app may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Doubt {
    uses: Uses,
    /// So many good sessions must come before the app gets an image again.
    left: u32,
    /// How often a session with the image of the app has died.
    times: u32,
    /// The app dies without images, too.
    is_of_app: bool,
}

impl Default for Doubt {
    fn default() -> Self {
        Doubt { uses: Uses::All, left: 0, times: 0, is_of_app: false }
    }
}

impl Doubt {
    fn after_death(self, died: Uses) -> Doubt {
        match died {
            Uses::All => {
                // 1, 4, 16 and then always 64.
                let left = 4u32.pow(self.times.min(3));
                Doubt { uses: Uses::Platform, left, times: self.times.saturating_add(1), is_of_app: false }
            }
            Uses::Platform if self.is_of_app => self,
            Uses::Platform => Doubt { uses: Uses::Nothing, ..self },
            Uses::Nothing => Doubt { uses: Uses::Platform, left: self.left.max(1), is_of_app: true, ..self },
        }
    }

    /// The caller has removed what is not used if the result uses it again.
    fn after_life(self, used: Uses) -> Doubt {
        match used {
            Uses::All => self,
            Uses::Platform if self.left > 1 => Doubt { left: self.left - 1, ..self },
            Uses::Platform | Uses::Nothing => Doubt { times: self.times, ..Doubt::default() },
        }
    }

    fn read(file: &Path) -> Doubt {
        let parse = |text: &str| {
            let mut words = text.split_whitespace();
            if words.next()? != PROGRAM {
                return None;
            }
            let uses = Uses::of(words.next()?)?;
            let (left, times) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
            Some(Doubt { uses, left, times, is_of_app: words.next() == Some("app") })
        };
        fs::read_to_string(file).ok().and_then(|text| parse(&text)).unwrap_or_default()
    }

    fn write(self, file: &Path) -> io::Result<()> {
        let Doubt { uses, left, times, is_of_app } = self;
        let whose = if is_of_app { "app" } else { "file" };
        patiently(|| fs::write(file, format!("{PROGRAM} {} {left} {times} {whose}\n", uses.name())))
    }
}

/// The first seconds of a session.
pub(crate) struct Trial {
    pub uses: Uses,
    /// What the log of the session says about it.
    pub news: Option<&'static str>,
    held: Arc<Held>,
    /// Ends the trial.
    _end: Rest,
}

struct Held {
    folder: PathBuf,
    /// The images of the app, and those of the platform.
    images: PathBuf,
    starts: PathBuf,
    uses: Uses,
    begin: SystemTime,
    /// None when the trial is over.
    run: Mutex<Option<(PathBuf, File)>>,
}

impl Trial {
    /// Looks how the last sessions of the app have ended. `app` is the folder for what sessions make out of it, `images` the one
    /// for its images, and `starts` the one for the start images.
    pub fn begin(app: &Path, images: &Path, starts: &Path) -> Trial {
        let folder = app.join("trial");
        let (doubt, has_died) = judge(&folder).unwrap_or_default();
        if doubt.uses < Uses::All {
            // If another session holds a file now, a later one removes it.
            let _ = remove(images, OF_APP, None);
        }
        // Whoever has no image yet does not die of it.
        let uses = if doubt.uses == Uses::All && !has_image(images) { Uses::Platform } else { doubt.uses };
        let news = match doubt.uses {
            Uses::Platform if has_died => {
                Some("The last session has died early. This one starts without the image of the app")
            }
            Uses::Nothing if has_died => {
                Some("The last sessions have died early. This one starts without images")
            }
            _ => None,
        };
        // A folder that cannot be written has no new image either.
        let run = hold(&folder, uses).ok();
        let (images, starts, begin) = (images.into(), starts.into(), SystemTime::now());
        let held = Held { folder, images, starts, uses, begin, run: Mutex::new(run) };
        let held = Arc::new(held);
        let end = Rest::after(TRIAL, {
            let held = held.clone();
            move || held.live(true)
        });
        end.used();
        Trial { uses: doubt.uses, news, held, _end: end }
    }

    /// The session has ended, and somebody knows why.
    pub fn end(&self, has_crashed: bool) {
        if has_crashed {
            // The file stays for the next session.
            self.held.run.lock().take();
        } else {
            self.held.live(false);
        }
    }
}

impl Held {
    /// The session was good until now. `is_long` tells if it has lived for the whole trial.
    ///
    /// The end of a session does not wait for the disk. The file keeps its lock until it is empty, so a session that starts
    /// meanwhile sees that this one has not died. If the process has to end before the disk answers, the next session does without
    /// some images for once.
    fn live(self: &Arc<Self>, is_long: bool) {
        let Some((path, file)) = self.run.lock().take() else { return };
        let held = self.clone();
        work_behind(move || {
            forget(&path, file);
            held.note_life(is_long);
        });
    }

    fn note_life(&self, is_long: bool) {
        let at = self.folder.join(DOUBT);
        let doubt = Doubt::read(&at);
        // A short one says too little about a file that all apps share.
        if doubt.uses != self.uses || self.uses == Uses::Nothing && !is_long {
            return;
        }
        let next = doubt.after_life(self.uses);
        if next.uses == Uses::All && doubt.uses != Uses::All {
            let has_no_start = || remove(&self.starts, OF_PLATFORM, Some(self.begin)).is_ok();
            let is_gone =
                remove(&self.images, OF_APP, None).is_ok() && (self.uses != Uses::Nothing || has_no_start());
            if !is_gone {
                return;
            }
        }
        if next != doubt {
            // The next session does the same again.
            let _ = next.write(&at);
        }
    }
}

impl Drop for Held {
    /// A session that did not get far enough to have an end.
    fn drop(&mut self) {
        if let Some((path, file)) = self.run.get_mut().take() {
            work_behind(move || forget(&path, file));
        }
    }
}

/// What this session may use, and whether an earlier one has died since the last look.
fn judge(folder: &Path) -> io::Result<(Doubt, bool)> {
    fs::create_dir_all(folder)?;
    let mut least = None;
    for path in fs::read_dir(folder)?.flatten().map(|e| e.path()) {
        if path.extension().is_some_and(|e| e == RUN)
            && let Some(uses) = died(&path)
        {
            least = Some(least.map_or(uses, |l: Uses| l.min(uses)));
        }
    }
    let at = folder.join(DOUBT);
    let doubt = Doubt::read(&at);
    let Some(least) = least else { return Ok((doubt, false)) };
    let next = doubt.after_death(least);
    if next != doubt {
        next.write(&at)?;
    }
    Ok((next, true))
}

/// What the session with this file has used, if it has died. The file goes then.
fn died(path: &Path) -> Option<Uses> {
    let mut file = File::options().read(true).write(true).open(path).ok()?;
    file.try_lock().ok()?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    // Without a text it belongs to a session that begins or ends at this moment.
    let uses = Uses::of(text.trim())?;
    forget(path, file);
    Some(uses)
}

/// Makes the file of this session.
fn hold(folder: &Path, uses: Uses) -> io::Result<(PathBuf, File)> {
    let mut last = io::ErrorKind::AlreadyExists.into();
    for number in 0..MOST {
        let path = folder.join(number.to_string()).with_extension(RUN);
        let mut file = match File::options().read(true).write(true).create_new(true).open(&path) {
            Ok(file) => file,
            // Another session has this number, or had it a moment ago.
            Err(e) => {
                last = e;
                continue;
            }
        };
        // The text comes after the lock, so a file with a text and without a lock is that of a dead session.
        if file.try_lock().is_ok() && file.write_all(uses.name().as_bytes()).is_ok() {
            return Ok((path, file));
        }
        forget(&path, file);
        return Err(io::ErrorKind::Unsupported.into());
    }
    Err(last)
}

/// Removes the file of a session. Whoever has opened it already finds no text in it.
fn forget(path: &Path, file: File) {
    let _ = file.set_len(0);
    let _ = fs::remove_file(path);
}

fn has_image(images: &Path) -> bool {
    let mut files = fs::read_dir(images).into_iter().flatten().flatten().map(|e| e.path());
    files.any(|p| p.extension().is_some_and(|e| e == "classes" || e == "new"))
}

/// Removes files with these endings, but not those that somebody has made since a time.
fn remove(folder: &Path, ends: &[&str], since: Option<SystemTime>) -> io::Result<()> {
    // A date in the future is that of a clock that was wrong.
    let is_new = |path: &Path| {
        let date = path.metadata().and_then(|file| file.modified());
        since.zip(date.ok()).is_some_and(|(since, date)| (since..=SystemTime::now()).contains(&date))
    };
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    for path in files.flatten().map(|e| e.path()) {
        if path.extension().and_then(|e| e.to_str()).is_some_and(|e| ends.contains(&e)) && !is_new(&path) {
            match patiently(|| fs::remove_file(&path)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    use super::*;

    /// The folder of an app.
    struct App(PathBuf);

    impl Drop for App {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Waits for the work that goes on behind the end of a session.
    fn settle() {
        bareapk_os::wait_for_saves(Duration::from_secs(20));
    }

    impl App {
        fn new() -> App {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("bareapk-trial-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
            let app = App(std::env::temp_dir().join(name));
            app.make_images();
            app
        }

        fn images(&self) -> PathBuf {
            self.0.join("image")
        }

        fn starts(&self) -> PathBuf {
            self.0.join("start")
        }

        fn make_images(&self) {
            for (folder, names) in [
                (self.images(), ["1.classes", "1.2.code", "1.lock"]),
                (self.starts(), ["1.image", "1.code", "lock"]),
            ] {
                fs::create_dir_all(&folder).unwrap();
                names.iter().for_each(|name| fs::write(folder.join(name), name).unwrap());
            }
        }

        fn start(&self) -> Trial {
            Trial::begin(&self.0, &self.images(), &self.starts())
        }

        /// A session that dies, and what the one before it has left it.
        fn die(&self) -> Uses {
            let trial = self.start();
            trial.end(true);
            trial.uses
        }

        fn live(&self) -> Uses {
            let trial = self.start();
            trial.held.live(true);
            settle();
            trial.uses
        }

        fn runs(&self) -> usize {
            let files = fs::read_dir(self.0.join("trial")).unwrap().flatten();
            files.filter(|f| f.path().extension().is_some_and(|e| e == RUN)).count()
        }
    }

    #[test]
    fn a_broken_image_of_an_app_goes() {
        let app = App::new();
        assert_eq!((app.live(), app.die()), (Uses::All, Uses::All));
        let next = app.start();
        assert_eq!(next.uses, Uses::Platform);
        assert!(next.news.unwrap().contains("without the image of the app"));
        assert!(!app.images().join("1.classes").exists() && !app.images().join("1.2.code").exists());
        assert!(app.images().join("1.lock").exists() && app.starts().join("1.image").exists());
        next.held.live(true);
        settle();
        assert_eq!((app.live(), app.runs()), (Uses::All, 0));
    }

    #[test]
    fn each_new_image_that_fails_makes_the_wait_longer() {
        let app = App::new();
        for wait in [1, 4, 16, 64, 64] {
            app.make_images();
            assert_eq!(app.die(), Uses::All);
            for _ in 0..wait {
                assert_eq!(app.live(), Uses::Platform);
            }
        }
        assert_eq!(app.live(), Uses::All);
    }

    #[test]
    fn a_broken_start_image_goes() {
        let app = App::new();
        assert_eq!((app.die(), app.die()), (Uses::All, Uses::Platform));
        let next = app.start();
        assert_eq!(next.uses, Uses::Nothing);
        assert!(app.starts().join("1.image").exists(), "nobody knows yet that it is the reason");
        // A short session does not say it either.
        next.end(false);
        settle();
        assert!(app.starts().join("1.image").exists());
        assert_eq!(app.live(), Uses::Nothing);
        assert!(!app.starts().join("1.image").exists() && app.starts().join("lock").exists());
        assert_eq!(app.live(), Uses::All);
    }

    #[test]
    fn a_start_image_from_this_session_stays() {
        let app = App::new();
        assert_eq!((app.die(), app.die()), (Uses::All, Uses::Platform));
        let next = app.start();
        assert_eq!(next.uses, Uses::Nothing);
        // The maker has found the damage, and its new file has the same name.
        let image = File::create(app.starts().join("1.image")).unwrap();
        image.set_modified(next.held.begin + Duration::from_nanos(1)).unwrap();
        next.held.live(true);
        settle();
        assert!(app.starts().join("1.image").exists());
        assert_eq!(app.live(), Uses::All);
    }

    #[test]
    fn an_app_that_always_dies_keeps_the_start_image() {
        let app = App::new();
        assert_eq!([app.die(), app.die(), app.die()], [Uses::All, Uses::Platform, Uses::Nothing]);
        assert_eq!([app.die(), app.die(), app.die()], [Uses::Platform; 3]);
        assert!(app.starts().join("1.image").exists());
        assert_eq!((app.live(), app.live()), (Uses::Platform, Uses::All));
    }

    #[test]
    fn without_an_image_the_start_image_is_in_doubt_first() {
        let app = App::new();
        fs::remove_file(app.images().join("1.classes")).unwrap();
        assert_eq!((app.die(), app.die()), (Uses::All, Uses::Nothing));
    }

    #[test]
    fn a_session_that_lives_or_ends_well_is_no_reason() {
        let app = App::new();
        let (first, second) = (app.start(), app.start());
        assert_eq!((second.uses, second.news, app.runs()), (Uses::All, None, 2));
        first.end(false);
        // It did not get far enough to have an end.
        drop(second);
        settle();
        assert_eq!((app.runs(), app.live()), (0, Uses::All));
        // After the trial a crash says nothing about the images.
        let old = app.start();
        old.held.live(true);
        settle();
        old.end(true);
        assert_eq!((app.runs(), app.live()), (0, Uses::All));
    }

    #[test]
    fn a_start_during_a_slow_end_sees_no_death() {
        let app = App::new();
        let old = app.start();
        let (release, released) = std::sync::mpsc::channel::<()>();
        // The disk is busy with something else.
        work_behind(move || _ = released.recv_timeout(Duration::from_secs(5)));
        old.end(false);
        let next = app.start();
        assert_eq!((next.uses, next.news, app.runs()), (Uses::All, None, 2));
        release.send(()).unwrap();
        settle();
        assert_eq!(app.runs(), 1);
        next.end(false);
        settle();
        assert_eq!(app.runs(), 0);
    }

    #[test]
    fn a_doubt_is_about_the_images_of_one_program() {
        let app = App::new();
        app.die();
        app.start().end(true);
        let at = app.0.join("trial").join(DOUBT);
        let doubt = Doubt { uses: Uses::Platform, left: 1, times: 1, is_of_app: false };
        assert_eq!(Doubt::read(&at), doubt);
        fs::write(&at, fs::read_to_string(&at).unwrap().replace(PROGRAM, "0.0.0")).unwrap();
        assert_eq!(Doubt::read(&at), Doubt::default());
        fs::write(&at, "nonsense").unwrap();
        assert_eq!(Doubt::read(&at), Doubt::default());
    }
}
