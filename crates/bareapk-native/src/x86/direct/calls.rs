//! System calls of the C library without a signal.
//!
//! The kernel hands a system call of guest code back as a signal, and that takes much longer than most of the calls themselves.
//! A game that reads its music in small parts makes more than a hundred thousand of them in a second. Nearly all of them come
//! from the small functions of the C library, so those have a call of the host in the place of the system call.
//!
//! The changed library is a file, and the guest finds it where the other one was. So its code is the same for an app that reads
//! the file as for one that reads the memory, and all sessions share its pages.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::UNIX_EPOCH;
use std::{fs, io};

use bareapk_os::{HostFolder, Mount, Os};

use super::switch;

/// `syscall; cmp rax, -4095`. So go all functions of the C library on that do nothing but a call.
const CALL: [u8; 8] = [0x0f, 0x05, 0x48, 0x3d, 0x01, 0xf0, 0xff, 0xff];
/// Bytes of the instructions in front of it that this file knows.
const BEFORE: usize = 5;
/// The folder for changed files, in that of the platform.
const FOLDER: &str = "direct";

/// The files with such functions, each with all its paths. The linker has a C library of its own.
const FILES: [&[&str]; 2] =
    [&["/system/lib64/libc.so", "/apex/com.android.runtime/lib64/bionic/libc.so"], &["/system/bin/linker64"]];

/// `call qword ptr gs:[n]`, which is as long as the two instructions. While guest code runs, the address of the way out is there.
fn replacement() -> [u8; 8] {
    let [a, b, c, d] = (switch::CALL as u32).to_le_bytes();
    [0x65, 0xff, 0x14, 0x25, a, b, c, d]
}

/// Changes the calls in `code` and returns how many there were. In front of each one is `mov eax, number`, in the function of one
/// call, or `mov r9, [rsp + 8]`, in the function `syscall`. Such a function may lose the same registers as all others, and it has
/// nothing below its stack pointer.
fn change(code: &mut [u8]) -> usize {
    let (known, new) = (u64::from_le_bytes(CALL), replacement());
    let mut count = 0;
    let mut i = BEFORE;
    while let Some(w) = code.get(i..i + CALL.len()) {
        if u64::from_le_bytes(w.try_into().unwrap_or_default()) != known {
            i += 1;
            continue;
        }
        let at = i - BEFORE;
        let is_known = match &code[at..i] {
            // With a prefix it is the number of something else.
            [0xb8, _, _, 0, 0] => at == 0 || code[at - 1] & 0xf0 != 0x40,
            [0x4c, 0x8b, 0x4c, 0x24, 8] => true,
            _ => false,
        };
        if is_known {
            code[i..i + CALL.len()].copy_from_slice(&new);
            count += 1;
        }
        i += CALL.len();
    }
    count
}

/// The changed copy of a file, in a folder for all sessions. None when there is nothing to change.
fn changed(source: &Path, folder: &Path) -> io::Result<Option<PathBuf>> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let about = fs::metadata(source)?;
    let time = about.modified()?.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    // Another version of this program can have another place for the address.
    let path = folder.join(format!("{name}-{}-{time:x}", switch::CALL));
    if fs::metadata(&path).is_ok_and(|there| there.len() == about.len()) {
        return Ok(Some(path));
    }
    let mut contents = fs::read(source)?;
    if change(&mut contents) == 0 {
        return Ok(None);
    }
    fs::create_dir_all(folder)?;
    // Another session can look for the file at any time, and trusts its length. So all of it is on the disk before it gets its
    // name.
    let temporary =
        folder.join(format!("{name}-{}-{}.new", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let done = fs::File::create(&temporary)
        .and_then(|mut f| f.write_all(&contents).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&temporary, &path));
    if done.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    done.map(|()| Some(path))
}

/// Shows the guest the changed files. They lie in the folder of the platform, or in `other` when nobody may write there. Without
/// them, each system call costs a signal, and nothing else is different.
pub fn shorten(os: &Os, other: Option<&Path>) {
    for paths in FILES {
        let Some(source) = os.host_path(paths[0]) else { continue };
        // Programs that the guest starts have the files of the first one.
        if source.parent().is_some_and(|p| p.ends_with(FOLDER)) {
            continue;
        }
        let platform = source.ancestors().nth(3);
        let mut places = [platform, other].into_iter().flatten();
        let file = places.find_map(|folder| changed(&source, &folder.join(FOLDER)).ok());
        // There is nothing to change, or no place for the changed file.
        let Some(file) = file.flatten() else { continue };
        for at in paths.iter().filter(|p| os.stat(p).is_ok()) {
            let _ = os.mount(Mount::host(*at, HostFolder::read_only(&file)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_only_calls_of_the_known_form() {
        let mut code = vec![0xcc; 3];
        let mut add = |bytes: &[&[u8]], before: usize| {
            let at = code.len() + before;
            code.extend(bytes.concat());
            at
        };
        let read = add(&[&[0xb8, 0, 0, 0, 0], &CALL, &[0xc3]], 5);
        // `mov r10, rcx` comes before it.
        let pread = add(&[&[0x49, 0x89, 0xca, 0xb8, 17, 0, 0, 0], &CALL], 8);
        let any = add(&[&[0x4c, 0x8b, 0x4c, 0x24, 8], &CALL], 5);
        // `mov r8d, 17` is no number of a call.
        add(&[&[0x41, 0xb8, 17, 0, 0, 0], &CALL], 0);
        // `vfork` takes the address of its caller off the stack, and puts it back behind the call.
        add(&[&[0x5f, 0xb8, 58, 0, 0, 0, 0x0f, 0x05, 0x57], &CALL[2..]], 0);
        // `mov rax, 15`, and the start of a call at the end.
        add(&[&[0x48, 0xc7, 0xc0, 15, 0, 0, 0, 0x0f, 0x05, 0xcc, 0xb8, 1, 0, 0, 0, 0x0f, 0x05, 0x48]], 0);
        let mut expected = code.clone();
        for at in [read, pread, any] {
            expected[at..at + 8].copy_from_slice(&replacement());
        }
        assert_eq!(change(&mut code), 3);
        assert_eq!(code, expected);
        assert_eq!(change(&mut code), 0);
        assert_eq!(change(&mut CALL.to_vec()), 0);
    }

    #[test]
    fn a_changed_file_is_made_once_for_each_source() {
        let folder = std::env::temp_dir().join(format!("bareapk-calls-{}", std::process::id()));
        let (source, made) = (folder.join("libc.so"), folder.join("made"));
        fs::create_dir_all(&folder).unwrap();
        let code = [&[0xb8, 0, 0, 0, 0], &CALL[..]].concat();
        fs::write(&source, &code).unwrap();
        let first = changed(&source, &made).unwrap().unwrap();
        assert_eq!(fs::read(&first).unwrap(), [&[0xb8, 0, 0, 0, 0], &replacement()[..]].concat());
        // What is there is taken, and a part of a file is not.
        fs::write(&first, [7; 13]).unwrap();
        assert_eq!(changed(&source, &made).unwrap(), Some(first.clone()));
        assert_eq!(fs::read(&first).unwrap(), [7; 13]);
        fs::write(&first, [7; 12]).unwrap();
        assert_eq!(changed(&source, &made).unwrap(), Some(first.clone()));
        assert_eq!(fs::read(&first).unwrap()[5..], replacement());
        // A platform that was made anew has a time of its own.
        let later = UNIX_EPOCH + std::time::Duration::from_secs(1);
        fs::File::options().write(true).open(&source).unwrap().set_modified(later).unwrap();
        assert_ne!(changed(&source, &made).unwrap(), Some(first));
        assert_eq!(fs::read_dir(&made).unwrap().count(), 2);
        fs::write(&source, [0xcc; 40]).unwrap();
        assert_eq!(changed(&source, &made).unwrap(), None);
        // Nobody can make a folder in a file.
        fs::write(&source, &code).unwrap();
        assert!(changed(&source, &source.join("made")).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }
}
