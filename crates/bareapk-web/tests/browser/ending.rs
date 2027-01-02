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

/// Numbers and command lines of the living processes of the browser with this folder.
#[cfg(target_os = "linux")]
fn numbered_processes_of(folder: &Path) -> Vec<(u32, String)> {
    // A browser in a snap has another folder, whose name is in this one.
    let in_snap = std::fs::read_to_string(folder.join("snap")).ok().filter(|name| !name.is_empty());
    let names = [Some(folder.to_string_lossy().into_owned()), in_snap];
    let read = |entry: std::io::Result<std::fs::DirEntry>| {
        let place = entry.ok()?.path();
        let id = place.file_name()?.to_str()?.parse::<u32>().ok()?;
        let line = std::fs::read(place.join("cmdline")).ok()?;
        let line = String::from_utf8_lossy(&line).replace('\0', " ");
        // The runner of the tests may have the folder in an argument too.
        let is_one = names.iter().flatten().any(|name| line.contains(name.as_str())) && line.contains("--");
        is_one.then_some((id, line))
    };
    std::fs::read_dir("/proc").unwrap().filter_map(read).collect()
}

#[cfg(target_os = "linux")]
fn processes_of(folder: &Path) -> Vec<String> {
    numbered_processes_of(folder).into_iter().map(|(_, line)| line).collect()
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

/// A browser for people prepares pages of its own beside each window. They need memory, and no app ever shows them.
#[cfg(target_os = "linux")]
#[test]
fn a_browser_has_only_the_pages_of_the_app() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<p>Hello");
    std::thread::sleep(Duration::from_secs(1));
    let all = processes_of(&s.folder());
    assert!(all.iter().any(|line| line.contains("--type=renderer")), "{all:#?}");
    assert!(!all.iter().any(|line| line.contains("--top-chrome-webui")), "{all:#?}");
}

#[test]
fn a_browser_that_starts_ends_too() {
    // In the first moments the browser gets its files, and then it starts.
    for wait in (0..24).chain([40, 150, 400]) {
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

/// Ends the browser as the system does it when there is no memory.
#[cfg(target_os = "linux")]
fn kill_browser_of(folder: &Path) {
    let is_main = |line: &str| line.contains("--headless") && !line.contains("--type=");
    let mut count = 0;
    for (id, _) in numbered_processes_of(folder).into_iter().filter(|(_, line)| is_main(line)) {
        count += 1;
        assert!(std::process::Command::new("kill").args(["-9", &id.to_string()]).status().unwrap().success());
    }
    assert!(count > 0, "there is no browser for {}", folder.display());
}

/// An app hears nothing of it, as long as the page comes in the end.
#[cfg(target_os = "linux")]
#[test]
fn a_page_comes_although_its_browser_ends() {
    use bareapk_web::page::Load;
    const SLOW: &str = "https://own.test/slow";
    let Some(mut s) = open(|_| {}) else { return };
    s.book.file(SLOW, "text/html", "<title>late</title>");
    // The browser has no document yet: it waits for the answer of the embedder.
    s.book.slow.lock().unwrap().push(SLOW.into());
    s.page.load(Load::Url { url: SLOW.into(), headers: Vec::new() });
    s.wait(&format!("nothing for {SLOW}"));
    kill_browser_of(&s.folder());
    s.wait("note the browser has ended before the page was there");
    s.wait(&format!("finished {SLOW}"));
    assert_eq!(s.evaluate("document.title"), "\"late\"");
    // A card that has failed may fail again.
    assert!(processes_of(&s.folder()).iter().any(|line| line.contains("--disable-gpu ")));
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.starts_with("gone") || l.starts_with("error")), "{lines:#?}");
    // A page that is there is another case, and the app must hear of its end.
    kill_browser_of(&s.folder());
    s.wait("gone true");
    s.page.load(Load::Url { url: SLOW.into(), headers: Vec::new() });
    s.wait(&format!("finished {SLOW}"));
    // Nobody tries a third time.
    s.book.slow.lock().unwrap().extend([SLOW.into(), SLOW.into()]);
    s.page.load(Load::Url { url: SLOW.into(), headers: Vec::new() });
    s.wait(&format!("nothing for {SLOW}"));
    kill_browser_of(&s.folder());
    s.wait(&format!("nothing for {SLOW}"));
    kill_browser_of(&s.folder());
    s.wait("gone true");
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
