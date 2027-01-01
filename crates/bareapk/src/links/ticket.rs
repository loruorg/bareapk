//! How a link finds the session that waits for it.
//!
//! Such a session has a folder with a ticket: a port on 127.0.0.1 and a secret that only the current user can read. A lock of the
//! system says that the session still runs, so a link never goes to a program that has the same port later.

use std::{
    fs::{DirBuilder, File},
    io::{self, Read as _, Write as _},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::wanted::Wanted;
use crate::Result;

const LOCK: &str = "lock";
const TICKET: &str = "ticket.json";
/// More than a browser gives to another program.
const LARGEST: u64 = 256 << 10;
/// How long the other side may take for its part of a letter.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the app may take to open the link.
const LONG_PATIENCE: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
pub struct Ticket {
    port: u16,
    secret: String,
    pub wanted: Wanted,
    /// When the app last opened a page, in milliseconds since 1970.
    opened: u128,
    #[serde(skip)]
    folder: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Letter {
    secret: String,
    link: String,
    /// What a Wayland compositor wants to see before it brings a window to the front.
    activation_token: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    error: Option<String>,
}

/// Opens a link in the app. The second text is the activation token.
pub type Take = Box<dyn Fn(String, Option<String>) -> Result<()> + Send>;

/// A session that waits for links, until this value goes.
pub struct Waiter {
    ticket: Ticket,
    lock: Option<File>,
    is_over: Arc<AtomicBool>,
}

fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis())
}

fn random() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A folder that only the current user can look into.
fn make_folder(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(path)
}

fn send(mut stream: &TcpStream, message: &impl Serialize) -> io::Result<()> {
    stream.write_all(&serde_json::to_vec(message)?)?;
    stream.shutdown(Shutdown::Write)
}

fn receive<T: DeserializeOwned>(stream: &TcpStream) -> io::Result<T> {
    let mut bytes = Vec::new();
    stream.take(LARGEST).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

impl Ticket {
    fn write(&self) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.folder)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.persist(self.folder.join(TICKET)).map(drop).map_err(|failed| failed.error)
    }

    fn address(&self) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.port).into()
    }

    /// Gives a link to the session. The error is a text for a person.
    pub fn post(&self, link: &str, activation_token: Option<String>) -> Result<(), String> {
        let letter = Letter { secret: self.secret.clone(), link: link.to_owned(), activation_token };
        let post = || {
            let stream = TcpStream::connect_timeout(&self.address(), PATIENCE)?;
            stream.set_write_timeout(Some(PATIENCE))?;
            stream.set_read_timeout(Some(LONG_PATIENCE))?;
            send(&stream, &letter)?;
            receive::<Answer>(&stream)
        };
        let answer = post().map_err(|error: io::Error| format!("the app does not answer: {error}"))?;
        answer.error.map_or(Ok(()), Err)
    }
}

/// If the session with this folder still waits. One that has ended without a word leaves the folder behind.
pub fn is_alive(folder: &Path) -> bool {
    let lock = File::options().write(true).open(folder.join(LOCK));
    lock.is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// The sessions that wait, the one that has opened a page last in front. What dead ones have left is removed.
pub fn all(links: &Path) -> Vec<Ticket> {
    let Ok(folders) = std::fs::read_dir(links) else { return Vec::new() };
    let mut tickets = Vec::new();
    for folder in folders.flatten().map(|entry| entry.path()) {
        // A session writes its ticket after it has its lock.
        let Ok(bytes) = std::fs::read(folder.join(TICKET)) else { continue };
        if !is_alive(&folder) {
            #[cfg(target_os = "macos")]
            super::handler::forget(&folder);
            // Another process can do the same at this moment.
            let _ = std::fs::remove_dir_all(&folder);
        } else if let Ok(ticket) = serde_json::from_slice::<Ticket>(&bytes) {
            tickets.push(Ticket { folder, ..ticket });
        }
    }
    tickets.sort_by_key(|ticket| std::cmp::Reverse(ticket.opened));
    tickets
}

impl Waiter {
    pub fn new(links: &Path, wanted: Wanted, take: Take) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let folder = links.join(random()?);
        make_folder(&folder)?;
        let lock = File::create(folder.join(LOCK))?;
        lock.lock()?;
        let ticket = Ticket { port, secret: random()?, wanted, opened: now(), folder };
        ticket.write()?;
        let is_over = Arc::new(AtomicBool::new(false));
        let (secret, end) = (ticket.secret.clone(), Arc::clone(&is_over));
        let serve = move || {
            for stream in listener.incoming() {
                if end.load(Ordering::Acquire) {
                    break;
                }
                // Whoever sent nonsense or went away needs no answer.
                let _ = stream.and_then(|stream| answer(&stream, &secret, &take));
            }
        };
        let waiter = Self { ticket, lock: Some(lock), is_over };
        thread::Builder::new().name("links".into()).spawn(serve)?;
        Ok(waiter)
    }

    /// The app has opened another page, so it is the one that waits for the next answer.
    pub fn renew(&mut self) -> io::Result<()> {
        self.ticket.opened = now();
        self.ticket.write()
    }

    /// Its name for the list of programs that open links.
    pub fn folder(&self) -> &Path {
        &self.ticket.folder
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Release);
        // The thread looks at that when somebody comes.
        let _ = TcpStream::connect_timeout(&self.ticket.address(), PATIENCE);
        // Some systems keep a file as long as it is open.
        self.lock = None;
        let _ = std::fs::remove_dir_all(&self.ticket.folder);
    }
}

fn answer(stream: &TcpStream, secret: &str, take: &Take) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let letter: Letter = receive(stream)?;
    if !crate::server::same(&letter.secret, secret) {
        return Ok(());
    }
    let error = take(letter.link, letter.activation_token).err().map(|failure| failure.message);
    send(stream, &Answer { error })
}
