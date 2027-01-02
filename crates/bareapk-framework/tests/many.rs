//! A program that lives long and starts many apps, one after the other. At the end it has the threads, the open files and the
//! memory that it had after the first rounds, and no runtime of an app that has ended.
//!
//! The run takes ten of the test apps. `STARTS=200` makes a long run of it, and `BAREAPK_APKS` names a folder with other apps.
//! Each fourth app starts again in another process of its device before it ends.

mod long;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Network, Orientation, Reply, Request, SessionOptions};
use bareapk_framework::App;
use long::{Life, Nobody, Use, ask, mapped, open_files, places, shell};

const STARTS: usize = 30;
/// Every so many starts an app gets another process.
const REPLACED: usize = 4;
/// Apps of one round. They stay open, and each one uses another part of the platform.
const APPS: [&str; 10] =
    ["drawings", "gallery", "machine", "rooms", "second", "sheets", "tested", "views", "web", "zooms"];
/// Megabytes that the program may have more at the end than after the second round.
const MOST_MORE: usize = 12;

fn apps(folder: &Path) -> Vec<PathBuf> {
    let Some(others) = std::env::var_os("BAREAPK_APKS") else {
        return APPS.map(|name| folder.join(name).with_extension("apk")).into();
    };
    let files = std::fs::read_dir(others).unwrap().map(|file| file.unwrap().path());
    let mut all: Vec<_> = files.filter(|file| file.extension().is_some_and(|kind| kind == "apk")).collect();
    all.sort_unstable();
    all
}

/// Starts an app, uses it for a moment and ends it.
fn visit(image: &Path, apk: &Path, folder: &Path, is_replaced: bool, lives: &mut Vec<(String, Life)>) {
    let name = apk.file_stem().unwrap().to_string_lossy().into_owned();
    let options = SessionOptions {
        network: Network::Off,
        sound: Some(false),
        ..SessionOptions::new(image, apk, folder.join(&name))
    };
    let app = App::start(options, Arc::new(Nobody)).unwrap();
    let mut note = |app: &App| lives.extend(app.runtime().life().map(|life| (name.clone(), life)));
    let idle = || ask(&app, Request::WaitForIdle { quiet_ms: 100, timeout_ms: 5000 });
    idle();
    if is_replaced {
        note(&app);
        let Reply::Info(info) = ask(&app, Request::Info) else { panic!("{name} has no name") };
        let again = format!("pm install -r $(pm path {} | head -1 | cut -d: -f2)", info.package);
        assert_eq!(shell(&app, &again), "Success\n", "{name}");
        idle();
    }
    ask(&app, Request::Rotate { orientation: Orientation::Landscape });
    idle();
    note(&app);
    drop(app);
    bareapk_os::wait_for_saves(Duration::from_secs(30));
}

/// The apps with a machine or a kernel that somebody still has, with the number of owners. Their threads say who it is.
fn left(lives: &[(String, Life)]) -> Vec<(&str, usize)> {
    for vm in lives.iter().filter_map(|(_, life)| life.upgrade()?.downcast::<bareapk_vm::Vm>().ok()) {
        eprintln!("{}", vm.describe_threads());
    }
    let owners = lives.iter().map(|(name, life)| (name.as_str(), Weak::strong_count(life)));
    owners.filter(|(_, owners)| *owners > 0).collect()
}

#[test]
fn a_program_with_many_apps_does_not_grow() {
    let Some((image, folder)) = places() else { return };
    let apps = apps(&folder);
    let wanted = std::env::var("STARTS").ok().and_then(|n| n.parse().ok());
    let starts = wanted.unwrap_or(STARTS).max(3 * apps.len());
    let profiles = std::env::temp_dir().join(format!("bareapk-test-many-{}", std::process::id()));

    let (start, mut lives) = (Instant::now(), Vec::new());
    let mut looks = vec![(0, Use::now(), 0)];
    for number in 1..=starts {
        let apk = &apps[(number - 1) % apps.len()];
        visit(&image, apk, &profiles, number.is_multiple_of(REPLACED), &mut lives);
        if number.is_multiple_of(apps.len()) {
            let (now, files) = (Use::at_rest(), mapped(&image));
            eprintln!("{number} starts in {:.0?}: {now:?}, {files} files of the platform", start.elapsed());
            looks.push((number, now, files));
            // Also a weak reference keeps memory.
            lives.retain(|(_, life)| life.strong_count() > 0);
        }
        if wanted.is_some() && number == 2 * apps.len() {
            bareapk_mem::trace_allocations();
        }
    }
    eprintln!("{:?}", bareapk_mem::heap_use());
    for part in bareapk_mem::parts().iter().filter(|part| part.dirty > 1 << 20) {
        eprintln!("{} MB changed of {} MB: {}", part.dirty >> 20, part.size >> 20, part.name);
    }
    for site in bareapk_mem::sites().iter().take(30) {
        eprintln!("{} KB, {} notes: {}", site.bytes >> 10, site.notes, site.functions.join(" < "));
    }
    std::fs::remove_dir_all(&profiles).unwrap();

    let left = left(&lives);
    assert!(left.is_empty(), "somebody still has a machine or a kernel of an app that has ended: {left:?}");
    // The first round makes everything that is made once, and the second one has files of the first.
    let (_, before, files_before) = looks[2];
    let (_, after, files_after) = looks[looks.len() - 1];
    assert!(after.threads <= before.threads + 2, "threads: {looks:?}");
    assert!(after.files <= before.files + 2, "open files: {before:?}, then {after:?}: {:#?}", open_files());
    assert!(after.megabytes <= before.megabytes + MOST_MORE, "memory: {looks:?}");
    assert!(files_after <= files_before + 8, "mapped files: {looks:?}");
}
