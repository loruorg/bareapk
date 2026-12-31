//! What the standard library sees of the files in memory. The build of the page runs it in Node: `bareapk-wasm.wasm files`.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// Needs one file of the page, `/page/hello.txt` with the text "hello from the page".
pub fn files() -> Result<(), String> {
    steps().map_err(|(step, error)| format!("{step}: {error}"))?;
    println!("files work");
    Ok(())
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
