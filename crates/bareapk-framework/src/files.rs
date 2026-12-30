//! Whole files and folders of the guest.

use bareapk_os::abi::{O_CLOEXEC, O_CREAT, O_DIRECTORY, O_TRUNC, O_WRONLY};
use bareapk_os::{Os, Result};
use bytes::Bytes;

/// The contents of a file by its guest path.
pub(crate) fn read(os: &Os, path: &str) -> Result<Vec<u8>> {
    let fd = os.open(path, O_CLOEXEC, 0)?;
    let mut out = vec![0; os.fstat(fd).map_or(0, |s| s.size as usize).max(4096)];
    let mut len = 0;
    let done = loop {
        if len == out.len() {
            out.resize(len * 2, 0);
        }
        match os.read(fd, &mut out[len..]) {
            Ok(0) => break Ok(()),
            Ok(n) => len += n,
            Err(error) => break Err(error),
        }
    };
    os.close(fd)?;
    done?;
    out.truncate(len);
    Ok(out)
}

/// Writes a whole file by its guest path.
pub(crate) fn write(os: &Os, path: &str, contents: &[u8]) -> Result<()> {
    let fd = os.open(path, O_CLOEXEC | O_CREAT | O_TRUNC | O_WRONLY, 0o600)?;
    let mut rest = contents;
    let done = loop {
        if rest.is_empty() {
            break Ok(());
        }
        match os.write(fd, rest) {
            Ok(count) => rest = &rest[count..],
            Err(error) => break Err(error),
        }
    };
    os.close(fd)?;
    done
}

/// The first bytes of a file, at most `most`.
pub(crate) fn read_some(os: &Os, path: &str, most: usize) -> Result<Vec<u8>> {
    let fd = os.open(path, O_CLOEXEC, 0)?;
    let mut out = vec![0; os.fstat(fd).map_or(0, |s| s.size as usize).min(most)];
    let mut len = 0;
    while len < out.len() {
        match os.read(fd, &mut out[len..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => len += n,
        }
    }
    os.close(fd)?;
    out.truncate(len);
    Ok(out)
}

/// The contents of a file, without a copy where the host has it as a file.
pub(crate) fn map(os: &Os, path: &str) -> Result<Bytes> {
    if let Some(host) = os.host_path(path)
        && let Ok(data) = bareapk_apk::map_file(host)
    {
        return Ok(data);
    }
    read(os, path).map(Bytes::from)
}

/// Makes a file with these contents, in place of one that is there.
pub(crate) fn write(os: &Os, path: &str, mut data: &[u8]) -> Result<()> {
    let fd = os.open(path, O_CLOEXEC | O_CREAT | O_TRUNC | O_WRONLY, 0o660)?;
    let mut done = Ok(());
    while !data.is_empty() && done.is_ok() {
        done = os.write(fd, data).map(|n| data = &data[n..]);
    }
    os.close(fd)?;
    done
}

/// The names in a folder. A folder that cannot be read is empty.
pub(crate) fn list(os: &Os, path: &str) -> Vec<String> {
    let Ok(fd) = os.open(path, O_CLOEXEC | O_DIRECTORY, 0) else { return Vec::new() };
    let mut names = Vec::new();
    let mut more = || {
        os.next_entries(fd, |entries, _| {
            names.extend(entries.iter().map(|e| e.name.clone()));
            entries.len()
        })
    };
    while more().is_ok_and(|n| n > 0) {}
    // Nothing was written, so closing cannot lose anything.
    let _ = os.close(fd);
    names.retain(|n| n != "." && n != "..");
    names
}
