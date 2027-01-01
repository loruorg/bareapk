//! Whole files and folders of the guest.

use bareapk_os::abi::{
    AT_FDCWD, AT_REMOVEDIR, MFD_CLOEXEC, O_CLOEXEC, O_CREAT, O_DIRECTORY, O_TRUNC, O_WRONLY,
};
use bareapk_os::{Fd, Os, Result};
use bytes::Bytes;

/// The contents of a file by its guest path.
pub(crate) fn read(os: &Os, path: &str) -> Result<Vec<u8>> {
    let fd = os.open(path, O_CLOEXEC, 0)?;
    let done = read_open(os, fd);
    os.close(fd)?;
    done
}

/// What is left of an open file, which stays open.
pub(crate) fn read_open(os: &Os, fd: Fd) -> Result<Vec<u8>> {
    let mut out = vec![0; os.fstat(fd).map_or(0, |s| s.size as usize).max(4096)];
    let mut len = 0;
    loop {
        if len == out.len() {
            out.resize(len * 2, 0);
        }
        match os.read(fd, &mut out[len..])? {
            0 => break,
            n => len += n,
        }
    }
    out.truncate(len);
    Ok(out)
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

/// An open file without a name that has these contents. It is read from the start.
pub(crate) fn unnamed(os: &Os, data: &[u8]) -> Result<Fd> {
    let fd = os.memfd_create("contents", MFD_CLOEXEC)?;
    let mut at = 0;
    while at < data.len() {
        match os.pwrite(fd, &data[at..], at as i64) {
            Ok(n) => at += n,
            Err(e) => {
                os.close(fd)?;
                return Err(e);
            }
        }
    }
    Ok(fd)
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

/// Removes everything that a package has stored. Its folders stay, because they belong to the device.
pub(crate) fn erase_package(os: &Os, package: &str) -> std::result::Result<(), String> {
    let erase = || {
        for folder in [format!("/data/data/{package}"), format!("/data/user_de/0/{package}")] {
            for name in list(os, &folder) {
                let path = format!("{folder}/{name}");
                remove_all(os, &path).map_err(|e| format!("{path}: {}", e.message()))?;
            }
        }
        Ok(())
    };
    // The shell asks for this, and it may not look into the folders itself.
    bareapk_os::act_as(None, erase)
}

/// Removes a file, or a folder with everything in it.
pub(crate) fn remove_all(os: &Os, path: &str) -> Result<()> {
    if os.lstat(path)?.is_dir() {
        for name in list(os, path) {
            remove_all(os, &format!("{path}/{name}"))?;
        }
        return os.unlinkat(AT_FDCWD, path, AT_REMOVEDIR);
    }
    os.unlinkat(AT_FDCWD, path, 0)
}
