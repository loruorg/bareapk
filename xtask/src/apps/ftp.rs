//! A file server for scripts: FTP with the files of a script, which an app can also change.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The port of the commands.
pub const PORT: &str = "21";
/// First of the numbers for connections with content.
const FIRST: u16 = 50_000;

/// Files by their whole path. A folder has no content.
type Files = BTreeMap<String, Option<Vec<u8>>>;

#[derive(Default)]
pub struct Ftp {
    hosts: HashMap<String, Mutex<Files>>,
    /// Who waits for a connection with content, by its port.
    waiting: Mutex<HashMap<u16, Sender<TcpStream>>>,
    ports: AtomicU16,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The path that a command means, from the folder where the client is.
fn resolve(folder: &str, path: &str) -> String {
    let whole = if path.starts_with('/') { path.to_owned() } else { format!("{folder}/{path}") };
    let mut parts: Vec<&str> = Vec::new();
    for part in whole.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    format!("/{}", parts.join("/"))
}

fn is_folder(files: &Files, path: &str) -> bool {
    path == "/" || files.get(path).is_some_and(Option::is_none)
}

/// Lines as those of `ls -l` for a file or for all in a folder.
fn list(files: &Files, path: &str) -> String {
    let line = |name: &str, content: &Option<Vec<u8>>| {
        let (kind, size) = content.as_ref().map_or(("drwxr-xr-x", 0), |c| ("-rw-r--r--", c.len()));
        format!("{kind} 1 owner group {size:>10} Jan 01 2020 {name}\r\n")
    };
    if let Some(content @ Some(_)) = files.get(path) {
        return line(path.rsplit('/').next().unwrap_or_default(), content);
    }
    children(files, path).map(|(name, content)| line(name, content)).collect()
}

fn children<'a>(files: &'a Files, folder: &str) -> impl Iterator<Item = (&'a str, &'a Option<Vec<u8>>)> {
    let start = format!("{}/", folder.trim_end_matches('/'));
    files.iter().filter_map(move |(path, content)| {
        let name = path.strip_prefix(start.as_str())?;
        (!name.contains('/')).then_some((name, content))
    })
}

impl Ftp {
    /// Adds a file and the folders above it.
    pub fn add(&mut self, host: &str, path: &str, content: Vec<u8>) {
        let files = self.hosts.entry(host.to_owned()).or_default();
        let files = files.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (at, _) in path.match_indices('/').skip(1) {
            files.entry(path[..at].to_owned()).or_insert(None);
        }
        files.insert(path.to_owned(), Some(content));
    }

    pub fn has(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    /// If a command waits for a connection at a port.
    pub fn expects(&self, port: &str) -> bool {
        port.parse().is_ok_and(|port: u16| lock(&self.waiting).contains_key(&port))
    }

    /// Hands a connection with content to the command that waits for it.
    pub fn take(&self, port: &str, client: TcpStream) {
        let waiting = port.parse().ok().and_then(|port: u16| lock(&self.waiting).remove(&port));
        if let Some(waiting) = waiting {
            // The command can have ended meanwhile, and then nobody needs the connection.
            let _ = waiting.send(client);
        }
    }

    fn open(&self) -> (u16, Receiver<TcpStream>) {
        let port = FIRST + self.ports.fetch_add(1, Relaxed) % 10_000;
        let (tell, told) = channel();
        lock(&self.waiting).insert(port, tell);
        (port, told)
    }

    /// Answers commands until the client leaves. `note` hears each of them.
    pub fn serve(&self, host: &str, client: TcpStream, note: impl Fn(String)) -> std::io::Result<()> {
        let Some(files) = self.hosts.get(host) else { return Ok(()) };
        let mut out = client.try_clone()?;
        let mut input = BufReader::new(client);
        let mut folder = "/".to_owned();
        let mut content: Option<Receiver<TcpStream>> = None;
        let mut from = None;
        let mut start = 0;
        out.write_all(b"220 ready\r\n")?;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let (command, argument) = line.trim_end().split_once(' ').unwrap_or((line.trim_end(), ""));
            let command = command.to_ascii_uppercase();
            let shown = if command == "PASS" { "" } else { argument };
            note(format!("{command} ftp://{host} {shown}").trim_end().to_owned());
            // `ls` takes options too.
            let named = argument.split(' ').find(|w| !w.starts_with('-')).unwrap_or_default();
            let named = if command == "LIST" || command == "NLST" { named } else { argument };
            let path = resolve(&folder, named);
            let answer: String = match command.as_str() {
                "USER" => "331 and the password".into(),
                "PASS" => "230 welcome".into(),
                "SYST" => "215 UNIX Type: L8".into(),
                "FEAT" => "211-Features\r\n UTF8\r\n SIZE\r\n EPSV\r\n REST STREAM\r\n211 End".into(),
                "TYPE" | "MODE" | "STRU" | "NOOP" | "OPTS" | "ALLO" | "SITE" => "200 yes".into(),
                "PWD" => format!("257 \"{folder}\""),
                "CWD" | "CDUP" => {
                    let path = if command == "CDUP" { resolve(&folder, "..") } else { path };
                    if is_folder(&lock(files), &path) {
                        folder = path;
                        "250 here".into()
                    } else {
                        "550 no such folder".into()
                    }
                }
                "PASV" | "EPSV" => {
                    let (port, waits) = self.open();
                    content = Some(waits);
                    if command == "EPSV" {
                        format!("229 Entering Extended Passive Mode (|||{port}|)")
                    } else {
                        format!("227 Entering Passive Mode (127,0,0,1,{},{})", port >> 8, port & 255)
                    }
                }
                "REST" => {
                    start = argument.parse().unwrap_or(0);
                    "350 from there".into()
                }
                "SIZE" => match lock(files).get(&path) {
                    Some(Some(bytes)) => format!("213 {}", bytes.len()),
                    _ => "550 no such file".into(),
                },
                "MDTM" => match lock(files).get(&path) {
                    Some(Some(_)) => "213 20200101000000".into(),
                    _ => "550 no such file".into(),
                },
                "LIST" | "NLST" | "RETR" | "STOR" | "APPE" => {
                    let known = lock(files).get(&path).cloned();
                    if command == "RETR" && !matches!(known, Some(Some(_))) {
                        "550 no such file".into()
                    } else {
                        out.write_all(b"150 here it comes\r\n")?;
                        let waits = content.take().and_then(|c| c.recv_timeout(Duration::from_secs(10)).ok());
                        let Some(mut stream) = waits else {
                            out.write_all(b"425 nobody took the connection\r\n")?;
                            continue;
                        };
                        let skipped = std::mem::take(&mut start);
                        let done = match command.as_str() {
                            "RETR" => {
                                let bytes = known.flatten().unwrap_or_default();
                                stream.write_all(bytes.get(skipped..).unwrap_or_default())
                            }
                            "LIST" => stream.write_all(list(&lock(files), &path).as_bytes()),
                            "NLST" => {
                                let names: String =
                                    children(&lock(files), &path).map(|(n, _)| format!("{n}\r\n")).collect();
                                stream.write_all(names.as_bytes())
                            }
                            _ => {
                                let mut bytes = known.flatten().unwrap_or_default();
                                bytes.truncate(if command == "APPE" { usize::MAX } else { skipped });
                                let read = stream.read_to_end(&mut bytes).map(drop);
                                lock(files).insert(path, Some(bytes));
                                read
                            }
                        };
                        // The client may have closed the connection already.
                        let _ = stream.shutdown(Shutdown::Both);
                        if done.is_ok() { "226 done".into() } else { "426 the connection broke".into() }
                    }
                }
                "MKD" => {
                    lock(files).insert(path.clone(), None);
                    format!("257 \"{path}\"")
                }
                "DELE" | "RMD" => match lock(files).remove(&path) {
                    Some(_) => "250 gone".into(),
                    None => "550 no such file".into(),
                },
                "RNFR" => {
                    let known = lock(files).contains_key(&path);
                    from = known.then_some(path);
                    if known { "350 and to what".into() } else { "550 no such file".into() }
                }
                "RNTO" => {
                    let mut files = lock(files);
                    match from.take().and_then(|from: String| files.remove(&from)) {
                        Some(content) => {
                            files.insert(path, content);
                            "250 moved".into()
                        }
                        None => "503 what".into(),
                    }
                }
                "QUIT" => {
                    out.write_all(b"221 bye\r\n")?;
                    return Ok(());
                }
                _ => "502 unknown".into(),
            };
            out.write_all(format!("{answer}\r\n").as_bytes())?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn finds_paths() {
        assert_eq!(resolve("/a/b", "../c"), "/a/c");
        assert_eq!(resolve("/a", "/x//y/."), "/x/y");
        assert_eq!(resolve("/", ".."), "/");
    }

    /// Both ends of a new connection.
    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (near, listener.accept().unwrap().0)
    }

    #[test]
    fn keeps_what_a_client_writes() {
        let mut ftp = Ftp::default();
        ftp.add("files.example", "/docs/a.txt", b"hello".to_vec());
        let ftp = Arc::new(ftp);
        let (near, far) = pair();
        let own = ftp.clone();
        let server = std::thread::spawn(move || own.serve("files.example", far, |_| {}));
        let mut input = BufReader::new(near.try_clone().unwrap());
        let mut near = near;
        let mut answer = || {
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            line
        };
        assert!(answer().starts_with("220"));
        // Sends something, or gives what the server sends.
        let mut transfer = |command: &str, send: Option<&[u8]>, answer: &mut dyn FnMut() -> String| {
            near.write_all(b"EPSV\r\n").unwrap();
            let port = answer().split("|||").nth(1).unwrap().split('|').next().unwrap().to_owned();
            near.write_all(format!("{command}\r\n").as_bytes()).unwrap();
            let (mut mine, theirs) = pair();
            assert!(ftp.expects(&port));
            ftp.take(&port, theirs);
            let mut got = String::new();
            match send {
                Some(bytes) => mine.write_all(bytes).unwrap(),
                None => drop(mine.read_to_string(&mut got).unwrap()),
            }
            drop(mine);
            assert!(answer().starts_with("150") && answer().starts_with("226"));
            got
        };
        assert_eq!(transfer("RETR /docs/a.txt", None, &mut answer), "hello");
        transfer("STOR docs/b.txt", Some(b"new"), &mut answer);
        let all = transfer("LIST /docs", None, &mut answer);
        assert!(
            all.contains(" 5 Jan 01 2020 a.txt\r\n") && all.contains(" 3 Jan 01 2020 b.txt\r\n"),
            "{all}"
        );
        near.write_all(b"SIZE /docs/b.txt\r\nRETR /none\r\nQUIT\r\n").unwrap();
        assert_eq!([answer(), answer(), answer()], ["213 3\r\n", "550 no such file\r\n", "221 bye\r\n"]);
        server.join().unwrap().unwrap();
    }
}
