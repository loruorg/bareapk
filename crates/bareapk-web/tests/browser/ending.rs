//! What is left of a browser after the end of an app, and what it asks for by itself.

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use crate::book::{open, open_with};

/// More than the end of an app may take on a computer that has much to do.
const END: Duration = Duration::from_secs(8);

/// A page that writes all the time, so that the browser always has something for the disk.
const WRITER: &str = "<title>Writer</title><script>
    let count = 0, store;
    indexedDB.open('all').onsuccess = e => { store = 1 };
    setInterval(() => {
        localStorage.setItem('n' + count % 50, 'x'.repeat(2000) + count++);
        document.cookie = 'n=' + count;
        if (store) indexedDB.open('db' + count % 9);
    }, 5);
</script>";

/// Command lines of living processes that name a folder.
#[cfg(target_os = "linux")]
fn processes_of(folder: &Path) -> Vec<String> {
    let read = |entry: std::io::Result<std::fs::DirEntry>| {
        let place = entry.ok()?.path();
        place.file_name()?.to_str()?.parse::<u32>().ok()?;
        let line = std::fs::read(place.join("cmdline")).ok()?;
        let line = String::from_utf8_lossy(&line).replace('\0', " ");
        // The runner of the tests may have the folder in an argument too.
        (line.contains(&*folder.to_string_lossy()) && line.contains("--")).then_some(line)
    };
    std::fs::read_dir("/proc").unwrap().filter_map(read).collect()
}

#[cfg(not(target_os = "linux"))]
fn processes_of(_: &Path) -> Vec<String> {
    Vec::new()
}

#[test]
fn nothing_is_left_after_the_end() {
    let Some(mut s) = open(|s| s.has_storage = true) else { return };
    let folder = s.folder();
    s.show(WRITER);
    s.until("localStorage.length", "50");
    let start = Instant::now();
    s.host.end();
    eprintln!("the browser has ended after {:?}", start.elapsed());
    assert!(start.elapsed() < END, "{:?}", start.elapsed());
    assert_eq!(processes_of(&folder), Vec::<String>::new());
    std::fs::remove_dir_all(&folder).unwrap();
    // A page that comes later starts none.
    s.page.reload();
    std::thread::sleep(Duration::from_secs(5));
    let left: Vec<_> = std::fs::read_dir(&folder).into_iter().flatten().collect();
    assert!(!folder.exists(), "it came back with {left:?}");
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.starts_with("gone")), "{lines:#?}");
}

#[test]
fn a_browser_that_starts_ends_too() {
    for wait in [0, 5, 40, 150, 400] {
        let Some(s) = open(|_| {}) else { return };
        let folder = s.folder();
        s.load("<p>Hello");
        std::thread::sleep(Duration::from_millis(wait));
        let start = Instant::now();
        s.host.end();
        assert!(start.elapsed() < END, "{wait}: {:?}", start.elapsed());
        assert_eq!(processes_of(&folder), Vec::<String>::new(), "{wait}");
        // It does not even have to exist by now.
        let _ = std::fs::remove_dir_all(&folder);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!folder.exists(), "{wait}");
    }
}

/// Shows a page for this time, and gives what the browser wanted from servers.
fn asked_by(program: Option<PathBuf>, time: Duration) -> Option<Vec<String>> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, asked) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let mut line = String::new();
            // One that says nothing is as good as none.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            if BufReader::new(stream).read_line(&mut line).is_ok() && tell.send(line).is_err() {
                return;
            }
        }
    });
    let all = |o: &mut bareapk_web::browser::Options| {
        (o.proxy, o.program) = (Some(format!("http://127.0.0.1:{port}")), program);
    };
    let mut s = open_with(all, |_| {})?;
    s.show("<link rel=preconnect href=https://other.test><p>Hello");
    std::thread::sleep(time);
    Some(asked.try_iter().collect())
}

/// The servers of the maker of the browser have no business with the user of an app, and that of a page only with what the app
/// does not answer.
#[test]
fn a_browser_asks_nobody_by_itself() {
    let Some(asked) = asked_by(None, Duration::from_secs(5)) else { return };
    assert_eq!(asked, Vec::<String>::new());
}

/// Some things a browser does only after a minute. `BAREAPK_BROWSERS` has the programs, with a colon between them.
#[test]
#[ignore = "takes 80 seconds for each browser"]
fn no_browser_asks_its_maker() {
    let programs = std::env::var_os("BAREAPK_BROWSERS").expect("BAREAPK_BROWSERS names browsers");
    for program in std::env::split_paths(&programs) {
        let asked = asked_by(Some(program.clone()), Duration::from_secs(80)).expect("the browser is there");
        eprintln!("{}: {asked:?}", program.display());
        assert_eq!(asked, Vec::<String>::new(), "{}", program.display());
    }
}
