use super::*;

const TEST: Build =
    Build { os: "test", processor: "test", name: "test", size: 5, sha256: "", program: "a/chrome" };

fn runtime(folder: &Path) -> Runtime {
    Runtime::in_folder(folder).unwrap().with_program("no-such-program")
}

/// Puts a program where a setup leaves the browser of this computer.
fn install(runtime: &Runtime, version: &str) -> Option<PathBuf> {
    let folder = runtime.browsers_folder().join(format!("chrome-{version}"));
    let program = Build::of(std::env::consts::OS, processor())?.program_in(&folder);
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, "").unwrap();
    fs::write(folder.join(USED), "").unwrap();
    Some(program)
}

#[test]
fn each_build_has_its_address() {
    let build = Build::of("linux", "x86_64").unwrap();
    let end = format!("/{VERSION}/linux64/chrome-linux64.zip");
    assert!(build.remote().url.starts_with(SERVER) && build.remote().url.ends_with(&end));
    let program = Build::of("macos", "aarch64").unwrap().program_in(Path::new("x"));
    assert!(program.starts_with("x/chrome-mac-arm64/Google Chrome for Testing.app"));
    assert!(BUILDS.iter().all(|build| build.sha256.len() == 64 && build.size > 100_000_000));
    assert!(Build::of("freebsd", "x86_64").is_none());
}

#[test]
fn the_newest_browser_counts() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = runtime(folder.path());
    let build = Build::of(std::env::consts::OS, processor());
    let none = runtime.own_status(build, None);
    assert!(!none.installed && none.path.is_none() && runtime.spare_browser().is_none());
    let Some(old) = install(&runtime, "99.0.1.2") else {
        assert_eq!(none.reason, Some(BrowserReason::Unsupported));
        return;
    };
    assert_eq!((none.reason, none.download_size), (Some(BrowserReason::Missing), build.unwrap().size));
    let status = runtime.own_status(build, None);
    assert_eq!((status.installed, status.own, status.reason), (true, true, Some(BrowserReason::Outdated)));
    assert_eq!((status.version.as_deref(), &status.path), (Some("99.0.1.2"), &Some(old)));
    let new = install(&runtime, VERSION).unwrap();
    let status = runtime.own_status(build, None);
    assert_eq!((status.reason, status.message, status.download_size), (None, None, 0));
    assert_eq!(runtime.spare_browser(), Some(new));
}

#[test]
fn a_computer_without_rights_gets_a_hint() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = runtime(folder.path());
    install(&runtime, VERSION);
    let build = Build::of("linux", "x86_64");
    for status in
        [runtime.own_status(build, Some("it is not allowed".to_owned())), BrowserStatus::none(None, None)]
    {
        assert_eq!((status.installed, status.reason), (false, Some(BrowserReason::Unsupported)));
        assert!(status.message.unwrap().contains("Install Google Chrome") && status.download_size == 0);
    }
}

#[test]
fn a_browser_in_use_stays() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = runtime(folder.path());
    let versions = ["99.0.1.1", "99.0.1.2", VERSION].map(|version| (version, install(&runtime, version)));
    if versions[0].1.is_none() {
        return;
    }
    let half = runtime.browsers_folder().join("new-1");
    fs::create_dir_all(&half).unwrap();
    let place = |version: &str| runtime.browsers_folder().join(format!("chrome-{version}"));
    let session = File::open(place("99.0.1.2").join(USED)).unwrap();
    session.lock_shared().unwrap();
    // Before a download, only what is not complete goes.
    runtime.remove_old_browsers("");
    assert!(!half.exists() && place("99.0.1.1").exists());
    runtime.remove_old_browsers(&format!("chrome-{VERSION}"));
    assert_eq!(versions.map(|(version, _)| place(version).exists()), [false, true, true]);
}

/// An entry of an archive with stored files, made on Unix.
fn archive(entries: &[(&str, u32, &str)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, mode, text) in entries {
        let at = out.len() as u32;
        let mut both = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for number in [bareapk_apk::crc32(text.as_bytes()), text.len() as u32, text.len() as u32] {
            both.extend(number.to_le_bytes());
        }
        both.extend((name.len() as u16).to_le_bytes());
        both.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&both);
        out.extend(name.as_bytes());
        out.extend(text.as_bytes());
        list.extend(b"PK\x01\x02\x14\x03");
        list.extend(&both);
        list.extend([0; 6]);
        list.extend((mode << 16).to_le_bytes());
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (at, len, count) = (out.len() as u32, list.len() as u32, entries.len() as u16);
    out.extend(list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count.to_le_bytes(), count.to_le_bytes()].concat());
    out.extend([len.to_le_bytes(), at.to_le_bytes()].concat());
    out.extend([0, 0]);
    out
}

/// What an archive of this test starts with.
fn ready(folder: &Path, entries: &[(&str, u32, &str)]) -> (Runtime, PathBuf) {
    let file = folder.join("a.zip");
    fs::write(&file, archive(entries)).unwrap();
    (runtime(folder), file)
}

fn count(runtime: &Runtime) -> usize {
    fs::read_dir(runtime.browsers_folder()).unwrap().count()
}

const SCRIPT: &str = "#!/bin/sh\necho Chrome 1\n";

#[test]
fn an_archive_is_whole_or_not_there() {
    let folder = tempfile::tempdir().unwrap();
    let good = [
        ("chrome-test/", 0o40755, ""),
        ("chrome-test/a/chrome", 0o100755, SCRIPT),
        ("chrome-test/a/text", 0o100644, "text"),
    ];
    let (runtime, file) = ready(folder.path(), &good);
    let mut parts = Vec::new();
    let mut keep = |event| {
        parts.push(event);
        true
    };
    runtime.keep_browser(&file, &TEST, &mut keep).unwrap();
    assert_eq!(parts.last(), Some(&SetupEvent::Unpack { name: "browser".into(), done: 2, total: 3 }));
    let program = runtime.browsers_folder().join(format!("chrome-{VERSION}/chrome-test/a/chrome"));
    assert_eq!(fs::read_to_string(&program).unwrap(), SCRIPT);

    // A cancelled one leaves nothing, and the one that is there stays.
    let stopped = runtime.keep_browser(&file, &TEST, &mut |_| false).unwrap_err();
    assert_eq!((stopped.kind, program.exists(), count(&runtime)), (FailureKind::Ended, true, 1));

    for bad in [("../out", 0o100644, "x"), ("chrome-test/out", 0o120755, "../../out")] {
        fs::write(&file, archive(&[bad])).unwrap();
        let error = runtime.keep_browser(&file, &TEST, &mut |_| true).unwrap_err();
        assert!(error.message.contains("the archive has a file at"), "{error}");
        assert_eq!(count(&runtime), 1);
    }
}

#[cfg(unix)]
#[test]
fn an_archive_keeps_its_links_and_rights() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let good = [
        ("chrome-test/a", 0o120755, "b"),
        ("chrome-test/b/chrome", 0o100755, SCRIPT),
        ("chrome-test/b/text", 0o100644, "text"),
    ];
    let (runtime, file) = ready(folder.path(), &good);
    runtime.keep_browser(&file, &TEST, &mut |_| true).unwrap();
    let place = runtime.browsers_folder().join(format!("chrome-{VERSION}/chrome-test"));
    assert_eq!(fs::read_to_string(place.join("a/chrome")).unwrap(), SCRIPT);
    let mode = |name: &str| fs::metadata(place.join(name)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("b/chrome"), mode("b/text")), (0o755, 0o644));
    assert!(fs::symlink_metadata(place.join("a")).unwrap().is_symlink());

    let broken = [("chrome-test/a/chrome", 0o100755, "#!/bin/sh\necho no library >&2\nexit 127\n")];
    fs::write(&file, archive(&broken)).unwrap();
    let error = runtime.keep_browser(&file, &TEST, &mut |_| true).unwrap_err();
    assert!(error.message.contains("does not start here: no library") && count(&runtime) == 1, "{error}");
}

/// The child of another thread holds a new file like this, until it starts its own program.
#[cfg(unix)]
#[test]
fn a_program_in_use_gets_another_try() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("chrome");
    fs::write(&program, SCRIPT).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let held = fs::OpenOptions::new().append(true).open(&program).unwrap();
    let child = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(held);
    });
    assert_eq!(answer(&program).unwrap(), None);
    child.join().unwrap();
}
