//! The file protocol of `adb push`, `pull`, `ls` and `sync`.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::Arc;

use bareapk_os::abi::{
    AT_FDCWD, AT_SYMLINK_NOFOLLOW, O_CLOEXEC, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY, S_IFLNK, S_IFMT,
};
use bareapk_os::{Errno, Fd, Os, Stat, Time, act_as};

use super::exactly;
use crate::link::Link;
use crate::stream::{Reader, Stream, Writer};

/// Most data in one block, by the protocol.
const BLOCK: usize = 64 << 10;
/// A longer path is no path.
const LONGEST_PATH: usize = 1024;
/// In the flags of the second version: only try, and change nothing.
const DRY_RUN: u32 = 0x8000_0000;

type Input = BufReader<Reader>;
type Output = BufWriter<Writer>;

pub(crate) fn run(link: &Arc<Link>, stream: &Arc<Stream>) -> bool {
    let input = BufReader::with_capacity(BLOCK, Reader(stream.clone()));
    let output = BufWriter::with_capacity(BLOCK + 8, Writer(stream.clone()));
    // An error here is a client that has gone.
    let os = link.shared.device.os();
    let _ = act_as(link.shared.user().actor(), || Files { os: &os, input, output }.serve());
    true
}

struct Files<'a> {
    os: &'a Arc<Os>,
    input: Input,
    output: Output,
}

impl Files<'_> {
    fn serve(&mut self) -> io::Result<()> {
        loop {
            let id = exactly::<4>(&mut self.input)?;
            let length = self.word()? as usize;
            if length > LONGEST_PATH {
                return self.fail("the path is too long");
            }
            let mut path = vec![0; length];
            self.input.read_exact(&mut path)?;
            match &id {
                b"STAT" => self.stat_short(&path)?,
                b"STA2" => self.stat(id, &path, true)?,
                b"LST2" => self.stat(id, &path, false)?,
                b"LIST" => self.list(&path, false)?,
                b"LIS2" => self.list(&path, true)?,
                b"SEND" => {
                    // The mode follows the last comma, as a decimal number.
                    let at = path.iter().rposition(|&byte| byte == b',').unwrap_or(path.len());
                    let mode = path.get(at + 1..).and_then(|m| std::str::from_utf8(m).ok()?.parse().ok());
                    self.take(&path[..at], mode.unwrap_or(0o100_644), false)?;
                }
                b"SND2" => {
                    let (_, mode, flags) = (exactly::<4>(&mut self.input)?, self.word()?, self.word()?);
                    if flags & !DRY_RUN != 0 {
                        return self.fail("this device takes no compressed files");
                    }
                    self.take(&path, mode, flags & DRY_RUN != 0)?;
                }
                b"RECV" => self.give(&path)?,
                b"RCV2" => {
                    let (_, flags) = (exactly::<4>(&mut self.input)?, self.word()?);
                    if flags != 0 {
                        return self.fail("this device sends no compressed files");
                    }
                    self.give(&path)?;
                }
                b"QUIT" => return self.output.flush(),
                _ => return self.fail(&format!("unknown command {}", id.escape_ascii())),
            }
            self.output.flush()?;
        }
    }

    fn word(&mut self) -> io::Result<u32> {
        exactly(&mut self.input).map(u32::from_le_bytes)
    }

    fn put(&mut self, id: &[u8; 4], words: &[u32]) -> io::Result<()> {
        self.output.write_all(id)?;
        words.iter().try_for_each(|word| self.output.write_all(&word.to_le_bytes()))
    }

    fn fail(&mut self, text: &str) -> io::Result<()> {
        self.put(b"FAIL", &[text.len() as u32])?;
        self.output.write_all(text.as_bytes())?;
        self.output.flush()
    }

    fn stat_short(&mut self, path: &[u8]) -> io::Result<()> {
        let stat = self.os.lstat(path).unwrap_or_default();
        self.put(b"STAT", &[stat.mode, stat.size as u32, stat.mtime.sec as u32])
    }

    fn stat(&mut self, id: [u8; 4], path: &[u8], follow: bool) -> io::Result<()> {
        let result = if follow { self.os.stat(path) } else { self.os.lstat(path) };
        self.put(&id, &[])?;
        self.long(result)
    }

    /// The fields that the second version has for a file.
    fn long(&mut self, stat: Result<Stat, Errno>) -> io::Result<()> {
        let error = stat.err().map_or(0, |error| error.raw() as u32);
        let stat = stat.unwrap_or_default();
        self.output.write_all(&error.to_le_bytes())?;
        for number in [stat.dev, stat.ino] {
            self.output.write_all(&number.to_le_bytes())?;
        }
        for number in [stat.mode, stat.nlink, stat.uid, stat.gid] {
            self.output.write_all(&number.to_le_bytes())?;
        }
        for number in [stat.size, stat.atime.sec, stat.mtime.sec, stat.ctime.sec] {
            self.output.write_all(&number.to_le_bytes())?;
        }
        Ok(())
    }

    fn list(&mut self, folder: &[u8], long: bool) -> io::Result<()> {
        for entry in self.os.read_dir(folder).unwrap_or_default() {
            let path = [folder, b"/", entry.name.as_bytes()].concat();
            let stat = self.os.lstat(&path);
            if long {
                self.put(b"DNT2", &[])?;
                self.long(stat)?;
            } else {
                let stat = stat.unwrap_or_default();
                self.put(b"DENT", &[stat.mode, stat.size as u32, stat.mtime.sec as u32])?;
            }
            self.output.write_all(&(entry.name.len() as u32).to_le_bytes())?;
            self.output.write_all(entry.name.as_bytes())?;
        }
        // The end has the form of an entry without a name.
        self.put(b"DONE", if long { &[0; 18] } else { &[0; 4] })
    }

    /// Sends a file to the client.
    fn give(&mut self, path: &[u8]) -> io::Result<()> {
        let file = match self.os.open(path, O_RDONLY | O_CLOEXEC, 0) {
            Ok(file) => file,
            Err(error) => return self.fail(&format!("open failed: {}", error.message())),
        };
        let mut block = vec![0; BLOCK];
        let result = loop {
            match self.os.read(file, &mut block) {
                Ok(0) => break self.put(b"DONE", &[0]),
                Ok(count) => {
                    let sent = self.put(b"DATA", &[count as u32]);
                    if let Err(error) = sent.and_then(|()| self.output.write_all(&block[..count])) {
                        break Err(error);
                    }
                }
                Err(error) => break self.fail(&format!("read failed: {}", error.message())),
            }
        };
        let _ = self.os.close(file);
        result
    }

    /// Takes a file or a symbolic link from the client.
    fn take(&mut self, path: &[u8], mode: u32, dry: bool) -> io::Result<()> {
        let is_link = mode & S_IFMT == S_IFLNK;
        let mut target = Vec::new();
        let mut file = if dry || is_link { Ok(None) } else { create(self.os, path, mode).map(Some) };
        let mut failure =
            file.as_ref().err().map(|error| format!("couldn't create file: {}", error.message()));
        // The client sends all of the file before it looks at an answer, so all of it is read.
        let time = loop {
            let id = exactly::<4>(&mut self.input)?;
            let number = self.word()?;
            match &id {
                b"DONE" => break number,
                b"DATA" if number as usize <= BLOCK => {
                    let mut block = vec![0; number as usize];
                    self.input.read_exact(&mut block)?;
                    if is_link {
                        target.extend(block.iter().take_while(|&&byte| byte != 0));
                    } else if let (Ok(Some(file)), None) = (&mut file, &failure) {
                        let written = write_all(self.os, *file, &block);
                        failure = written.err().map(|error| format!("write failed: {}", error.message()));
                    }
                }
                _ => return self.fail("this is not the data of a file"),
            }
        };
        if let Ok(Some(file)) = file {
            let _ = self.os.close(file);
        }
        if is_link && !dry {
            let made = link(self.os, path, &target);
            failure = made.err().map(|error| format!("couldn't create symlink: {}", error.message()));
        }
        if let Some(text) = failure {
            if matches!(file, Ok(Some(_))) {
                let _ = self.os.unlink(path);
            }
            return self.fail(&text);
        }
        if !dry {
            let time = Some(Time { sec: i64::from(time), nsec: 0 });
            // Some folders of a device keep no times. The file is there all the same.
            let _ = self.os.utimensat(AT_FDCWD, path, time, time, AT_SYMLINK_NOFOLLOW);
        }
        self.put(b"OKAY", &[0])
    }
}

/// Opens a new file. Missing folders on the way are made.
fn create(os: &Os, path: &[u8], mode: u32) -> Result<Fd, Errno> {
    // A push must not write through a link, so an old file or link goes first.
    if os.lstat(path).is_ok_and(|stat| !stat.is_dir()) {
        os.unlink(path)?;
    }
    // What a person pushes is for everybody on the device.
    let mode = mode & 0o777 | (mode & 0o700) >> 3 | (mode & 0o700) >> 6;
    let open = || os.open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, mode);
    let file = match open() {
        Err(Errno::ENOENT) => {
            make_folders(os, path)?;
            open()?
        }
        other => other?,
    };
    // `open` applies the mask of the process.
    let _ = os.fchmod(file, mode);
    Ok(file)
}

fn make_folders(os: &Os, path: &[u8]) -> Result<(), Errno> {
    for (at, _) in path.iter().enumerate().skip(1).filter(|(_, byte)| **byte == b'/') {
        match os.mkdir(&path[..at], 0o771) {
            Ok(()) | Err(Errno::EEXIST) => {}
            // Folders near the root cannot be made, but they exist.
            Err(_) if os.stat(&path[..at]).is_ok_and(|stat| stat.is_dir()) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn link(os: &Os, path: &[u8], target: &[u8]) -> Result<(), Errno> {
    if os.lstat(path).is_ok() {
        os.unlink(path)?;
    }
    match os.symlink(target, path) {
        Err(Errno::ENOENT) => {
            make_folders(os, path)?;
            os.symlink(target, path)
        }
        other => other,
    }
}

fn write_all(os: &Os, file: Fd, mut data: &[u8]) -> Result<(), Errno> {
    while !data.is_empty() {
        let count = os.write(file, data)?;
        data = data.get(count..).filter(|_| count > 0).ok_or(Errno::EIO)?;
    }
    Ok(())
}
