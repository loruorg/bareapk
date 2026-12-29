//! Downloads a package. A download that stopped goes on where it was.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sha1::{Digest, Sha1};

use crate::catalog::{Accepted, Package};
use crate::package::PackageFile;
use crate::progress::report;
use crate::write::hex;
use crate::{Error, Event, Progress, Result};

const ATTEMPTS: u32 = 6;
/// Largest list that is read into memory.
const TEXT_LIMIT: u64 = 16 << 20;

/// A client for Google's server. TLS is pure Rust. The variables `HTTPS_PROXY` and `NO_PROXY` count.
pub struct Http {
    agent: ureq::Agent,
}

impl Http {
    pub fn new() -> Result<Self> {
        let provider = Arc::new(rustls_rustcrypto::provider());
        let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(provider).build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .user_agent(concat!("bareapk-image/", env!("CARGO_PKG_VERSION")))
            .build();
        Ok(Self { agent: config.new_agent() })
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
    fs::create_dir_all(folder).map_err(Error::io("create", folder))?;
    let name = package.url.rsplit('/').next().unwrap_or_default();
    let path = folder.join(name);
    let partial = folder.join(format!("{name}.partial"));
    let done = PackageFile { path: path.clone(), sha1: Some(package.sha1.clone()) };
    if path.exists() {
        let mut hash = Sha1::new();
        let mut file = File::open(&path).map_err(Error::io("read", &path))?;
        feed(&mut file, &path, &mut hash, package.size, progress)?;
        compare(&path, hash, package)?;
        return Ok(done);
    }

    let open = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&partial);
    let mut file = open.map_err(Error::io("create", &partial))?;
    // Another program that downloads the same package has the file.
    file.try_lock().map_err(|e| Error::io("lock", &partial)(e.into()))?;
    let mut hash = Sha1::new();
    let mut have = feed(&mut file, &partial, &mut hash, package.size, progress)?;
    if have > package.size {
        file.set_len(0).and_then(|()| file.rewind()).map_err(Error::io("write", &partial))?;
        (hash, have) = (Sha1::new(), 0);
    }
    let mut failed = 0;
    while have < package.size {
        let before = have;
        match transfer(http, package, &mut file, &partial, &mut hash, &mut have, progress) {
            Ok(()) => {}
            Err(error @ Error::Network { .. }) => {
                // Progress since the last failure means that the network works, only not for long.
                failed = if have > before { 1 } else { failed + 1 };
                if failed >= ATTEMPTS {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_secs(1 << failed));
            }
            Err(error) => return Err(error),
        }
    }
    file.sync_all().map_err(Error::io("write", &partial))?;
    if let Err(error) = compare(&partial, hash, package) {
        // It would fail again and again, so the next try must start from zero.
        drop(file);
        fs::remove_file(&partial).map_err(Error::io("remove", &partial))?;
        return Err(error);
    }
    drop(file);
    fs::rename(&partial, &path).map_err(Error::io("rename", &partial))?;
    Ok(done)
}

/// Puts what is in the file into the checksum. Leaves the file at its end.
fn feed(file: &mut File, path: &Path, hash: &mut Sha1, total: u64, progress: Progress) -> Result<u64> {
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

fn transfer(
    http: &Http,
    package: &Package,
    file: &mut File,
    path: &Path,
    hash: &mut Sha1,
    have: &mut u64,
    progress: Progress,
) -> Result<()> {
    let url = package.url.as_str();
    let mut request = http.agent.get(url);
    if *have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let mut answer = request.call().map_err(|e| network(url, &e))?;
    match answer.status().as_u16() {
        206 if *have > 0 => {}
        200 => {
            // The server sends everything again.
            file.set_len(0).and_then(|()| file.rewind()).map_err(Error::io("write", path))?;
            *hash = Sha1::new();
            *have = 0;
        }
        status @ 500.. => return Err(network(url, &format!("the server answered {status}"))),
        status => return Err(Error::Refused { url: url.to_owned(), status }),
    }
    let mut body = answer.body_mut().as_reader();
    let mut buffer = vec![0; 1 << 18];
    while *have < package.size {
        let read = body.read(&mut buffer).map_err(|e| network(url, &e))?;
        if read == 0 {
            return Err(network(
                url,
                &format!("the connection ended after {have} of {} bytes", package.size),
            ));
        }
        let left = usize::try_from(package.size - *have).unwrap_or(usize::MAX);
        let part = &buffer[..read.min(left)];
        file.write_all(part).map_err(Error::io("write", path))?;
        hash.update(part);
        *have += part.len() as u64;
        report(progress, Event::Download { done: *have, total: package.size })?;
    }
    Ok(())
}

fn compare(path: &Path, hash: Sha1, package: &Package) -> Result<()> {
    let found = hex(&hash.finalize());
    if found == package.sha1 {
        return Ok(());
    }
    Err(Error::Checksum { path: path.display().to_string(), expected: package.sha1.clone(), found })
}
