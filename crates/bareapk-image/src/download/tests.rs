use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

use super::*;
use crate::{Abi, Catalog};

/// What the server does with one connection.
#[derive(Clone, Copy)]
enum Act {
    /// Sends so many bytes and then nothing more, but the connection stays.
    Stop(usize),
    /// Sends so many bytes and ends the connection.
    Cut(usize),
    All,
}

struct Server {
    package: Package,
    /// The `Range` of each request.
    asked: Arc<Mutex<Vec<Option<String>>>>,
}

fn data(seed: u8) -> Vec<u8> {
    (0..300_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 ^ seed).collect()
}

fn answer(stream: &mut TcpStream, file: &[u8], tag: &str, range: Option<&str>, act: Act) {
    let from: usize =
        range.map_or(0, |r| r.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap());
    let (total, rest) = (file.len(), &file[from..]);
    let first = match range {
        Some(_) => format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{total}", total - 1),
        None => "200 OK".to_owned(),
    };
    let head = format!("HTTP/1.1 {first}\r\nETag: \"{tag}\"\r\nContent-Length: {}\r\n\r\n", rest.len());
    stream.write_all(head.as_bytes()).unwrap();
    let count = match act {
        Act::Stop(count) | Act::Cut(count) => count,
        Act::All => rest.len(),
    };
    // The client can be away already.
    let _ = stream.write_all(&rest[..count]);
    if let Act::Stop(_) = act {
        let _ = stream.read(&mut [0]);
    }
}

impl Server {
    /// Answers one connection after the other, each with a file, its tag and an act.
    fn start(connections: Vec<(Vec<u8>, &'static str, Act)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let catalog = Catalog::parse(crate::catalog::tests::TEXT).unwrap();
        let mut package = catalog.find("34", Abi::Arm64V8a).unwrap().clone();
        let last = &connections.last().unwrap().0;
        package.url = format!("http://127.0.0.1:{port}/a.zip");
        (package.size, package.sha1) = (last.len() as u64, hex(&Sha1::digest(last)));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            let mut left = VecDeque::from(connections);
            while let Some((file, tag, act)) = left.pop_front() {
                let (mut stream, _) = listener.accept().unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(|line| line.ok());
                let head: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
                let range = head.iter().find_map(|line| {
                    line.split_once(": ").filter(|(name, _)| name.eq_ignore_ascii_case("range"))
                });
                let range = range.map(|(_, value)| value.to_owned());
                log.lock().unwrap().push(range.clone());
                std::thread::spawn(move || answer(&mut stream, &file, tag, range.as_deref(), act));
            }
        });
        Self { package, asked }
    }

    fn download(&self, folder: &Path, silence: Duration, progress: Progress) -> Result<PackageFile> {
        let http = Http::with(silence, Duration::from_millis(5), false);
        download(&http, &self.package, &self.package.license().accept(), folder, progress)
    }

    fn asked(&self) -> Vec<Option<String>> {
        self.asked.lock().unwrap().clone()
    }
}

const SOON: Duration = Duration::from_millis(300);

fn from(byte: u64) -> Option<String> {
    Some(format!("bytes={byte}-"))
}

fn folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("bareapk-download-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn a_silent_network_costs_a_new_connection() {
    let file = data(1);
    let server = Server::start(vec![
        (file.clone(), "1", Act::Stop(100_000)),
        (file.clone(), "1", Act::Cut(50_000)),
        (file.clone(), "1", Act::All),
    ]);
    let folder = folder("silent");
    let (mut waits, mut most) = (0, 0);
    let result = server.download(&folder, SOON, &mut |event| {
        match event {
            Event::Interrupted { .. } => waits += 1,
            Event::Download { done, .. } => {
                assert!(done >= most, "{done} after {most}");
                most = done;
            }
            _ => {}
        }
        true
    });
    assert_eq!(fs::read(result.unwrap().path).unwrap(), file);
    assert_eq!(server.asked(), [None, from(100_000), from(150_000)]);
    assert!(waits >= 2);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn another_file_on_the_server_starts_from_zero() {
    let (old, new) = (data(1), data(2));
    let mut long = new.clone();
    long.push(7);
    for (tag, second) in [("2", new.clone()), ("1", long)] {
        let server = Server::start(vec![
            (old.clone(), "1", Act::Cut(100_000)),
            (second, tag, Act::Cut(10)),
            (new.clone(), "3", Act::All),
        ]);
        let folder = folder(&format!("other-{tag}"));
        let result = server.download(&folder, SOON, &mut |_| true);
        assert_eq!(fs::read(result.unwrap().path).unwrap(), new);
        assert_eq!(server.asked(), [None, from(100_000), None]);
        fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn a_wrong_part_of_an_earlier_run_is_thrown_away() {
    let file = data(1);
    let server = Server::start(vec![(file.clone(), "1", Act::All), (file.clone(), "1", Act::All)]);
    let folder = folder("earlier");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.zip.partial"), vec![9; 1000]).unwrap();
    let result = server.download(&folder, SOON, &mut |_| true);
    assert_eq!(fs::read(result.unwrap().path).unwrap(), file);
    assert_eq!(server.asked(), [from(1000), None]);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_cancel_does_not_wait_for_the_network() {
    let server = Server::start(vec![(data(1), "1", Act::Stop(100_000)), (data(1), "1", Act::All)]);
    let folder = folder("cancel");
    let mut silent = None;
    let result = server.download(&folder, Duration::from_secs(30), &mut |event| {
        if matches!(event, Event::Download { done: 100_000, .. }) {
            silent.get_or_insert_with(Instant::now);
        }
        silent.is_none_or(|since: Instant| since.elapsed() < SOON)
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(silent.unwrap().elapsed() < Duration::from_secs(5));
    // The next run goes on.
    let result = server.download(&folder, SOON, &mut |_| true);
    assert_eq!(fs::read(result.unwrap().path).unwrap(), data(1));
    assert_eq!(server.asked(), [None, from(100_000)]);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_network_that_stays_away_is_an_error_that_says_what_is_next() {
    let mut server = Server::start(vec![(data(1), "1", Act::All)]);
    // Nobody listens on this port.
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    server.package.url = format!("http://{free}/a.zip");
    let folder = folder("away");
    let mut waits = 0;
    let result = server.download(&folder, SOON, &mut |event| {
        waits += usize::from(matches!(event, Event::Interrupted { .. }));
        true
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("cannot download") && error.contains("goes on where this one ended"), "{error}");
    assert!(waits >= 5);
    fs::remove_dir_all(folder).unwrap();
}
