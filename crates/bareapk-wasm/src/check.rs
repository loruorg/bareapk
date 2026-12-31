//! What the standard library sees of the files in memory. The build of the page runs it in Node: `bareapk-wasm.wasm files`.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use bareapk_os::abi::{GUEST_PAGE, MAP_PRIVATE, O_RDONLY, PROT_READ, PROT_WRITE};
use bareapk_os::{Errno, HostFolder, Mount, Os, OsConfig};

/// Needs one file of the page, `/page/hello.txt` with the text "hello from the page".
pub fn files() -> Result<(), String> {
    maps().map_err(|error| format!("mappings: {}", error.message()))??;
    steps().map_err(|(step, error)| format!("{step}: {error}"))?;
    println!("files work");
    Ok(())
}

/// Mappings of a file that nobody writes to are the same bytes, and each one ends by itself.
fn maps() -> Result<Result<(), String>, Errno> {
    let mut config = OsConfig::default();
    config.mounts.push(Mount::host("/files", HostFolder::read_only("/page")));
    let os = Os::new(config)?;
    let fd = os.open("/files/hello.txt", O_RDONLY, 0)?;
    // SAFETY: the system chooses each address.
    let map = |prot| unsafe { os.mmap(0, 19, prot, MAP_PRIVATE, fd, 0) };
    let (first, second, own) = (map(PROT_READ)?, map(PROT_READ)?, map(PROT_READ | PROT_WRITE)?);
    // SAFETY: a mapping has whole pages, and this one lives until its use below.
    let page = |at: usize| unsafe { std::slice::from_raw_parts(at as *const u8, GUEST_PAGE) };
    let is_good =
        |at| page(at).starts_with(b"hello from the page\0") && page(at)[19..].iter().all(|b| *b == 0);
    if first != second || own == first || !is_good(first) || !is_good(own) {
        return Ok(Err(format!("three mappings at {first:x}, {second:x} and {own:x}")));
    }
    // SAFETY: nobody writes there after this, and nobody uses a mapping after its end.
    let (writes, ends) = unsafe {
        let writes = os.mprotect(first, GUEST_PAGE, PROT_READ | PROT_WRITE);
        os.munmap(first, GUEST_PAGE)?;
        let is_there = is_good(second) && os.memory().allows(second, 1, PROT_READ);
        os.munmap(second, GUEST_PAGE)?;
        os.munmap(own, GUEST_PAGE)?;
        (writes, is_there && !os.memory().allows(second, 1, PROT_READ))
    };
    os.close(fd)?;
    let is_good = writes == Err(Errno::EACCES) && ends;
    Ok(if is_good { Ok(()) } else { Err(format!("writes {writes:?}, ends {ends}")) })
}

fn steps() -> Result<(), (&'static str, io::Error)> {
    let at = |step| move |error| (step, error);
    let wrong = |step, text: String| Err((step, io::Error::other(text)));
    let hello = Path::new("/page/hello.txt");
    let text = fs::read_to_string(hello).map_err(at("a file of the page"))?;
    if text != "hello from the page" || hello.metadata().map_err(at("its size"))?.len() != 19 {
        return wrong("a file of the page", text);
    }
    File::options().append(true).open(hello).and_then(|mut f| f.write_all(b"!")).map_err(at("its change"))?;
    fs::create_dir_all("/data/a/b").map_err(at("folders"))?;
    fs::write("/data/a/b/c", [7; 100_000]).map_err(at("a write"))?;
    let mut file = File::options().read(true).write(true).open("/data/a/b/c").map_err(at("an open"))?;
    file.seek(SeekFrom::End(-1)).and_then(|_| file.write_all(b"end")).map_err(at("a write at the end"))?;
    let mut last = String::new();
    file.seek(SeekFrom::Start(99_999)).and_then(|_| file.read_to_string(&mut last)).map_err(at("a seek"))?;
    file.set_len(10).map_err(at("a new length"))?;
    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    file.set_modified(time).map_err(at("a time"))?;
    let facts = file.metadata().map_err(at("facts"))?;
    if last != "end" || facts.len() != 10 || facts.modified().map_err(at("facts"))? != time {
        return wrong("a file", format!("{last}, {facts:?}"));
    }
    fs::rename("/data/a/b", "/data/d").map_err(at("a new name"))?;
    fs::copy(hello, "/data/d/copy").map_err(at("a copy"))?;
    let list = fs::read_dir("/data/d").and_then(Iterator::collect::<io::Result<Vec<_>>>);
    let mut names: Vec<_> = list.map_err(at("a list"))?.iter().map(|entry| entry.file_name()).collect();
    names.sort();
    if names != ["c", "copy"] {
        return wrong("a list", format!("{names:?}"));
    }
    let threads: Vec<_> = (0..4)
        .map(|i: u8| {
            std::thread::spawn(move || -> io::Result<bool> {
                let name = format!("/tmp/thread-{i}");
                for round in 0..200 {
                    fs::write(&name, vec![i; round])?;
                    if fs::read(&name)? != vec![i; round] {
                        return Ok(false);
                    }
                }
                fs::remove_file(&name).map(|()| true)
            })
        })
        .collect();
    for thread in threads {
        let is_good = thread.join().map_err(|_| ("threads", io::Error::other("one has ended")))?;
        if !is_good.map_err(at("threads"))? {
            return wrong("threads", "one has read the bytes of another".into());
        }
    }
    fs::remove_dir_all("/data").map_err(at("the end of folders"))?;
    match fs::metadata("/data/d/c") {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => wrong("a file that is gone", format!("{other:?}")),
    }
}
