//! An app with web pages that ends in any moment leaves nothing: no runtime, no thread and no open file. Its pages have threads of their
//! own, which wait for a browser.
//!
//! `ENDS=300` makes a long run of it, `APPS=web,webkit` names the apps, and `MOST=8000` is the longest life of one in milliseconds.

mod long;

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Network, Orientation, Request, SessionOptions};
use bareapk_framework::App;
use long::{Life, Nobody, Use, ask, mapped, open_files, places, shell};

/// So many ends look at each part of a page once.
const ENDS: u64 = 12;
/// By then an app has made its pages and has used them.
const MOST: u64 = 2500;
/// An app that is closed is gone at once for a person.
const SLOW: Duration = Duration::from_secs(1);
/// A browser that gets no answer is killed after a shorter time.
const PATIENCE: Duration = Duration::from_secs(20);

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// The names of the threads of this process, with the function of the kernel in which each one waits.
fn threads() -> Vec<String> {
    let all = std::fs::read_dir("/proc/self/task").unwrap().flatten();
    let read =
        |task: &std::fs::DirEntry, file| std::fs::read_to_string(task.path().join(file)).unwrap_or_default();
    all.map(|task| {
        format!("{} {} {}", task.file_name().display(), read(&task, "comm").trim(), read(&task, "wchan"))
    })
    .collect()
}

/// Waits until nobody has the machine and the kernel of an app. Gives what is left.
fn rest(lives: &[Life]) -> Vec<usize> {
    let end = Instant::now() + PATIENCE;
    loop {
        let owners: Vec<usize> = lives.iter().map(Weak::strong_count).collect();
        if owners.iter().all(|count| *count == 0) || Instant::now() > end {
            return owners;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_app_with_pages_ends_in_each_moment() {
    let Some((image, folder)) = places() else { return };
    let apps = std::env::var("APPS").unwrap_or_else(|_| "leaves,web,webkit".into());
    let apps: Vec<&str> = apps.split(',').collect();
    let (ends, most) = (number("ENDS").unwrap_or(ENDS), number("MOST").unwrap_or(MOST));
    let profiles = std::env::temp_dir().join(format!("bareapk-test-page-ends-{}", std::process::id()));
    let mut before = None;
    let (mut left, mut slowest) = (Vec::new(), (Duration::ZERO, "", Duration::ZERO));
    for end in 0..ends {
        let name = apps[end as usize % apps.len()];
        // Steps that have no common divisor with the number of ends come to each part of the time.
        let life = Duration::from_millis(end * 7919 % most);
        let options = SessionOptions {
            network: Network::Off,
            sound: Some(false),
            ..SessionOptions::new(&image, folder.join(name).with_extension("apk"), profiles.join(name))
        };
        let app = App::start(options, Arc::new(Nobody)).unwrap();
        let mut lives: Vec<Life> = app.runtime().life().into();
        // A turn makes the page again. An update of the app takes its process away, and another one begins.
        match end % 4 {
            1 => {
                std::thread::sleep(life / 2);
                ask(&app, Request::Rotate { orientation: Orientation::Landscape });
                std::thread::sleep(life / 2);
            }
            3 => {
                std::thread::sleep(life / 2);
                let again = format!("pm install -r $(pm path com.bareapk.{name} | head -1 | cut -d: -f2)");
                assert_eq!(shell(&app, &again), "Success\n", "{name}");
                lives.extend(app.runtime().life());
                std::thread::sleep(life / 2);
            }
            _ => std::thread::sleep(life),
        }
        // Some have a page in another process too.
        lives.extend(app.runtime().lives());
        let began = Instant::now();
        drop(app);
        let took = began.elapsed();
        if took > SLOW {
            eprintln!("{name} after {life:?} needs {took:?} to end");
        }
        slowest = slowest.max((took, name, life));
        let owners = rest(&lives);
        if owners.iter().any(|count| *count > 0) {
            eprintln!(
                "{name} after {life:?}, which ended in {took:?}: owners {owners:?}, threads {:#?}",
                threads()
            );
            if let Some(vm) = lives.iter().find_map(|life| life.upgrade()?.downcast::<bareapk_vm::Vm>().ok())
            {
                eprintln!("{}", vm.describe_threads());
            }
            left.push((name, life, owners));
        }
        // The first ones make everything that is made once.
        if end == 2 * apps.len() as u64 {
            before = Some((Use::now(), mapped()));
        }
    }
    eprintln!("the slowest end: {slowest:?}");
    std::fs::remove_dir_all(&profiles).unwrap();
    assert!(
        left.is_empty(),
        "somebody still has the machine or the kernel of an app that has ended: {left:?}"
    );
    let ((before, files_before), after) = (before.unwrap(), Use::at_rest());
    assert!(after.threads <= before.threads + 2, "threads: {before:?}, then {after:?}: {:#?}", threads());
    let files_after = mapped();
    assert!(files_after <= files_before + 8, "mapped files: {files_before}, then {files_after}");
    assert!(after.files <= before.files + 2, "open files: {before:?}, then {after:?}: {:#?}", open_files());
}
