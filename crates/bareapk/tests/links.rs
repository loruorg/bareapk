//! A link goes through the real list of the system to the real program, and from there to the session that waits. No browser and no window
//! take part.
//!
//! For a moment the list has a scheme that nobody else uses. So the test runs only where `CI` is set.

#![cfg(any(target_os = "macos", windows))]

use std::{
    path::Path,
    process::{Command, Output},
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use bareapk::{Runtime, links::Stand};

const PROGRAM: &str = env!("CARGO_BIN_EXE_bareapk");
/// A system that is busy, or that looks at a new program first.
const PATIENCE: Duration = Duration::from_secs(40);

/// Opens a link as a browser does, without bringing anything to the front.
#[cfg(target_os = "macos")]
fn open(link: &str) -> Output {
    Command::new("open").args(["-g", link]).output().unwrap()
}

#[cfg(windows)]
fn open(link: &str) -> Output {
    Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", link]).output().unwrap()
}

/// What the list of the system says about a scheme: all entries with its name. It is empty when no program has it.
#[cfg(target_os = "macos")]
fn listed(scheme: &str) -> String {
    let list = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    let all = Command::new(list).arg("-dump").output().unwrap();
    let all = String::from_utf8_lossy(&all.stdout);
    let line = "-".repeat(80);
    all.split(&line).filter(|entry| entry.contains(scheme)).collect::<Vec<_>>().join(&line)
}

#[cfg(windows)]
fn listed(scheme: &str) -> String {
    let key = format!(r"HKCU\Software\Classes\{scheme}");
    let found = Command::new("reg").args(["query", &key, "/s"]).output().unwrap();
    String::from_utf8_lossy(&found.stdout).trim().to_owned()
}

/// How many folders of sessions there are.
fn tickets(data: &Path) -> usize {
    std::fs::read_dir(data.join("links")).map_or(0, Iterator::count)
}

#[test]
fn the_system_brings_a_link_back() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: CI is not set, and this test changes the list of the system for a moment");
        return;
    }
    // Not the folder for temporary files: macOS gives no links to a program there.
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let data = folder.path().join("bare data");
    let runtime = Runtime::in_folder(&data).unwrap();
    let scheme = format!("bareapk-test-{}", std::process::id());
    assert_eq!(listed(&scheme), "", "somebody has the scheme already");

    let (tell, links) = channel();
    let begin = Instant::now();
    let stand = Stand::new(&runtime, Path::new(PROGRAM), &scheme, move |link| {
        // The test may be over.
        let _ = tell.send(link);
    });
    let stand = stand.unwrap();
    eprintln!("in the list after {:?}", begin.elapsed());
    assert!(listed(&scheme).contains(&scheme) && tickets(&data) == 1);
    for number in 1..=2 {
        let link = format!("{scheme}:/back?code={number}&x=a%20b&y=%C3%BC#end");
        let begin = Instant::now();
        let opened = open(&link);
        let why = || format!("{}\n{}", String::from_utf8_lossy(&opened.stderr), listed(&scheme));
        assert!(opened.status.success(), "{}", why());
        assert_eq!(links.recv_timeout(PATIENCE).as_deref(), Ok(&*link));
        eprintln!("link {number} is there after {:?}", begin.elapsed());
    }

    drop(stand);
    assert_eq!((listed(&scheme), tickets(&data)), (String::new(), 0), "something stays");
}

/// macOS starts no program out of such a folder, so the session says why no link comes.
#[cfg(target_os = "macos")]
#[test]
fn a_folder_for_temporary_files_gets_no_links() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: CI is not set, and this test changes the list of the system for a moment");
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(folder.path()).unwrap();
    let scheme = format!("bareapk-test-{}-temporary", std::process::id());
    let why = Stand::new(&runtime, Path::new(PROGRAM), &scheme, |_| {}).err().unwrap();
    assert!(why.contains("folder for temporary files"), "{why}");
    assert_eq!((listed(&scheme), tickets(folder.path())), (String::new(), 0), "something stays");
}
