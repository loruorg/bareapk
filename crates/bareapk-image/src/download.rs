//! Downloads a file. A download that stopped goes on where it was, also in the next run of the program.

mod part;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::catalog::{Accepted, Package};
use crate::package::PackageFile;
use crate::progress::report;
use crate::write::hex;
use crate::{Error, Event, Progress, Result};

pub use part::Part;

const ATTEMPTS: u32 = 6;
/// A connection that sends nothing for this time is dead, for example after a change of the Wi-Fi.
const SILENCE: Duration = Duration::from_secs(30);
/// The wait after a failure is twice this, then four times, and so on.
const PAUSE: Duration = Duration::from_secs(1);
/// Somebody who cancels waits no longer than this.
const TICK: Duration = Duration::from_millis(100);
/// Largest list that is read into memory.
const TEXT_LIMIT: u64 = 16 << 20;

/// A client for Google's server. TLS is pure Rust. The variables `HTTPS_PROXY` and `NO_PROXY` count.
pub struct Http {
    agent: ureq::Agent,
    pause: Duration,
}

impl Http {
    pub fn new() -> Result<Self> {
        Ok(Self::with(SILENCE, PAUSE, true))
    }

    fn with(silence: Duration, pause: Duration, https_only: bool) -> Self {
        let provider = Arc::new(rustls_rustcrypto::provider());
        let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(provider).build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(https_only)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(silence))
            .user_agent(concat!("bareapk-image/", env!("CARGO_PKG_VERSION")))
            .build();
        Self { agent: config.new_agent(), pause }
    }

    pub(crate) fn text(&self, url: &str) -> Result<String> {
        let mut answer = self.agent.get(url).call().map_err(|e| network(url, &e))?;
        match answer.status().as_u16() {
            200 => answer
                .body_mut()
                .with_config()
                .limit(TEXT_LIMIT)
                .read_to_string()
                .map_err(|e| network(url, &e)),
            status => Err(Error::Refused { url: url.to_owned(), status }),
        }
    }
}

fn network(url: &str, error: &dyn std::fmt::Display) -> Error {
    Error::Network { url: url.to_owned(), detail: error.to_string() }
}

/// A file of a server that this program knows before the download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub url: String,
    pub size: u64,
    pub sum: Sum,
}

/// A checksum in hexadecimal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sum {
    Sha1(String),
    Sha256(String),
}

impl Sum {
    fn hash(&self) -> Hash {
        match self {
            Self::Sha1(_) => Hash::Sha1(Sha1::new()),
            Self::Sha256(_) => Hash::Sha256(Sha256::new()),
        }
    }

    fn text(&self) -> &str {
        let (Self::Sha1(text) | Self::Sha256(text)) = self;
        text
    }
}

/// The checksum of the bytes that came so far.
enum Hash {
    Sha1(Sha1),
    Sha256(Sha256),
}

impl Hash {
    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha1(hash) => hash.update(data),
            Self::Sha256(hash) => hash.update(data),
        }
    }

    fn text(self) -> String {
        match self {
            Self::Sha1(hash) => hex(&hash.finalize()),
            Self::Sha256(hash) => hex(&hash.finalize()),
        }
    }
}

/// Downloads a package into `folder` and compares its SHA-1. `accepted` must come from the licence of this package. A
/// file that is already there is only compared.
pub fn download(
    http: &Http,
    package: &Package,
    accepted: &Accepted,
    folder: &Path,
    progress: Progress,
) -> Result<PackageFile> {
    if accepted.digest != package.license().digest() {
        return Err(Error::unsupported(
            "licence",
            format!("the accepted text is not that of {}", package.id),
        ));
    }
    let remote =
        Remote { url: package.url.clone(), size: package.size, sum: Sum::Sha1(package.sha1.clone()) };
    let path = download_file(http, &remote, folder, progress)?;
    Ok(PackageFile { path, sha1: Some(package.sha1.clone()) })
}

/// Downloads a file into `folder` and compares its checksum. It gets the last part of its address as its name. A file that is
/// already there is only compared.
pub fn download_file(http: &Http, remote: &Remote, folder: &Path, progress: Progress) -> Result<PathBuf> {
    fs::create_dir_all(folder).map_err(Error::io("create", folder))?;
    let name = remote.url.rsplit('/').next().unwrap_or_default();
    let path = folder.join(name);
    let partial = folder.join(format!("{name}.partial"));
    if path.exists() {
        let mut hash = remote.sum.hash();
        let mut file = File::open(&path).map_err(Error::io("read", &path))?;
        feed(&mut file, &path, &mut hash, remote.size, progress)?;
        compare(&path, hash, remote)?;
        return Ok(path);
    }

    let open = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&partial);
    let mut file = open.map_err(Error::io("create", &partial))?;
    // Another program that downloads the same package has the file.
    file.try_lock().map_err(|e| Error::io("lock", &partial)(e.into()))?;
    let mut hash = remote.sum.hash();
    let have = feed(&mut file, &partial, &mut hash, remote.size, progress)?;
    let mut begun = Begun { file, path: &partial, hash, have, tag: None, is_own: have == 0, got: 0 };
    if have > remote.size {
        begun.restart(remote)?;
    }
    loop {
        begun.fill(http, remote, progress)?;
        begun.file.sync_all().map_err(Error::io("write", &partial))?;
        let hash = std::mem::replace(&mut begun.hash, remote.sum.hash());
        let Err(error) = compare(&partial, hash, remote) else { break };
        // What an earlier run left can be from another file.
        if !begun.is_own {
            begun.restart(remote)?;
            continue;
        }
        // It would fail again and again, so the next try must start from zero.
        drop(begun);
        fs::remove_file(&partial).map_err(Error::io("remove", &partial))?;
        return Err(error);
    }
    drop(begun);
    fs::rename(&partial, &path).map_err(Error::io("rename", &partial))?;
    Ok(path)
}

/// A file that is not complete.
struct Begun<'a> {
    file: File,
    path: &'a Path,
    /// The checksum of what is in the file.
    hash: Hash,
    have: u64,
    /// The server's name for the version of its file.
    tag: Option<String>,
    /// Nothing in the file is from an earlier run of the program.
    is_own: bool,
    /// Bytes that came in this run.
    got: u64,
}

impl Begun<'_> {
    fn restart(&mut self, remote: &Remote) -> Result<()> {
        self.file.set_len(0).and_then(|()| self.file.rewind()).map_err(Error::io("write", self.path))?;
        (self.hash, self.have, self.is_own) = (remote.sum.hash(), 0, true);
        Ok(())
    }

    /// Gets what is missing, over as many connections as it needs.
    fn fill(&mut self, http: &Http, remote: &Remote, progress: Progress) -> Result<()> {
        let mut failed = 0;
        while self.have < remote.size {
            let before = self.got;
            match self.transfer(http, remote, progress) {
                Ok(()) => {}
                Err(Error::Network { url, detail }) => {
                    // Progress since the last failure means that the network works, only not for long.
                    failed = if self.got > before { 1 } else { failed + 1 };
                    if failed >= ATTEMPTS {
                        let detail = format!("{detail}. The next setup goes on where this one ended");
                        return Err(Error::Network { url, detail });
                    }
                    wait(http.pause * (1 << failed), progress)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Gets what one connection gives.
    fn transfer(&mut self, http: &Http, remote: &Remote, progress: Progress) -> Result<()> {
        let parts = receive(http, remote, self.have, self.tag.clone());
        while self.have < remote.size {
            match parts.recv_timeout(TICK) {
                Ok(Ok(Piece::Begin { from, tag })) => {
                    if from != self.have {
                        self.restart(remote)?;
                    }
                    self.tag = tag;
                }
                Ok(Ok(Piece::Data(data))) => {
                    let left = usize::try_from(remote.size - self.have).unwrap_or(usize::MAX);
                    let data = &data[..data.len().min(left)];
                    self.file.write_all(data).map_err(Error::io("write", self.path))?;
                    self.hash.update(data);
                    self.have += data.len() as u64;
                    self.got += data.len() as u64;
                }
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    let detail = format!("the connection ended after {} of {} bytes", self.have, remote.size);
                    return Err(network(&remote.url, &detail));
                }
            }
            report(progress, Event::Download { done: self.have, total: remote.size })?;
        }
        Ok(())
    }
}

/// Waits before the next connection.
fn wait(time: Duration, progress: Progress) -> Result<()> {
    let end = Instant::now() + time;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        report(progress, Event::Interrupted { seconds })?;
        std::thread::sleep(left.min(TICK));
    }
}

/// What a connection gives.
enum Piece {
    /// The data begins at this byte.
    Begin {
        from: u64,
        tag: Option<String>,
    },
    Data(Vec<u8>),
}

/// Reads the package from a byte on. It has its own thread, because a read from a silent network cannot be cancelled. After a
/// cancel the thread ends by itself.
fn receive(http: &Http, remote: &Remote, from: u64, tag: Option<String>) -> Receiver<Result<Piece>> {
    let (sender, receiver) = mpsc::sync_channel(4);
    let (agent, url, size) = (http.agent.clone(), remote.url.clone(), remote.size);
    std::thread::spawn(move || {
        if let Err(error) = read(&agent, &url, from, tag.as_deref(), size, &sender) {
            // Nobody listens after a cancel.
            let _ = sender.send(Err(error));
        }
    });
    receiver
}

fn read(
    agent: &ureq::Agent,
    url: &str,
    from: u64,
    tag: Option<&str>,
    size: u64,
    sender: &SyncSender<Result<Piece>>,
) -> Result<()> {
    let mut request = agent.get(url);
    if from > 0 {
        request = request.header("Range", format!("bytes={from}-"));
    }
    let mut answer = request.call().map_err(|e| network(url, &e))?;
    let header = |name| answer.headers().get(name).and_then(|value| value.to_str().ok());
    let new_tag = header("etag").map(str::to_owned);
    let length = match answer.status().as_u16() {
        // `bytes 5-9/10`
        206 if from > 0 => header("content-range").and_then(|range| range.rsplit('/').next()),
        200 => header("content-length"),
        // The file of the server ends before this byte.
        416 if from > 0 => Some("0"),
        status @ (429 | 500..) => return Err(network(url, &format!("the server answered {status}"))),
        status => return Err(Error::Refused { url: url.to_owned(), status }),
    };
    let length: Option<u64> = length.and_then(|length| length.parse().ok());
    let is_other = length.is_some_and(|length| length != size);
    let is_rest = answer.status().as_u16() != 200;
    if is_rest && (is_other || tag.is_some_and(|tag| new_tag.as_deref().is_some_and(|new| new != tag))) {
        return read(agent, url, 0, None, size, sender);
    }
    if is_other {
        let detail = format!("{url} has {} bytes, and {size} are right", length.unwrap_or_default());
        return Err(Error::malformed("download", detail));
    }
    let begin = Piece::Begin { from: if is_rest { from } else { 0 }, tag: new_tag };
    if sender.send(Ok(begin)).is_err() {
        return Ok(());
    }
    let mut body = answer.body_mut().as_reader();
    let mut buffer = vec![0; 1 << 18];
    loop {
        let read = body.read(&mut buffer).map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut => network(url, &"the network sends nothing"),
            _ => network(url, &error),
        })?;
        if read == 0 || sender.send(Ok(Piece::Data(buffer[..read].to_vec()))).is_err() {
            return Ok(());
        }
    }
}

/// Puts what is in the file into the checksum. Leaves the file at its end.
fn feed(file: &mut File, path: &Path, hash: &mut Hash, total: u64, progress: Progress) -> Result<u64> {
    let mut buffer = vec![0; 1 << 20];
    let mut done = 0;
    file.seek(SeekFrom::Start(0)).map_err(Error::io("read", path))?;
    loop {
        let read = file.read(&mut buffer).map_err(Error::io("read", path))?;
        if read == 0 {
            return Ok(done);
        }
        hash.update(&buffer[..read]);
        done += read as u64;
        report(progress, Event::Verify { done, total })?;
    }
}

fn compare(path: &Path, hash: Hash, remote: &Remote) -> Result<()> {
    let found = hash.text();
    if found == remote.sum.text() {
        return Ok(());
    }
    Err(Error::Checksum { path: path.display().to_string(), expected: remote.sum.text().to_owned(), found })
}

#[cfg(test)]
mod tests;
