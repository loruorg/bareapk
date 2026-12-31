//! `pm install` and its sessions: another version of the app takes the place of the one that runs.
//!
//! A session is a folder with the files that came so far, because each command of `adb install-multiple` is a program of its
//! own.

use bareapk_os::abi::{AT_FDCWD, AT_REMOVEDIR, O_CLOEXEC, O_CREAT, O_TRUNC, O_WRONLY};

use crate::io::{Done, Input, Stop};
use crate::run::Env;

const FOLDER: &str = "/data/local/tmp/.install";
/// Files in a session for its options: an older version may come, and the package gets all permissions.
const DOWNGRADE: &str = "downgrade";
const GRANT: &str = "grant";

/// What the options of a command say.
#[derive(Default, Debug, PartialEq)]
struct Wish {
    downgrade: bool,
    grant: bool,
    /// Bytes that come from the input.
    size: Option<u64>,
    /// Words that are not options.
    words: Vec<String>,
}

fn read(arguments: &[String]) -> Wish {
    let mut out = Wish::default();
    let mut rest = arguments.iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-d" | "--allow-downgrade" => out.downgrade = true,
            "-g" => out.grant = true,
            "-S" => out.size = rest.next().and_then(|n| n.parse().ok()),
            // These have a value that changes nothing on a device with one app and one user.
            "-i"
            | "-p"
            | "--user"
            | "--abi"
            | "--originating-uri"
            | "--referrer"
            | "--pkg"
            | "--package-source"
            | "--install-location"
            | "--install-reason"
            | "--dexopt-compiler-filter" => drop(rest.next()),
            "-" => out.words.push(word.clone()),
            _ if word.starts_with('-') => {}
            _ => out.words.push(word.clone()),
        }
    }
    out
}

fn failure(env: &mut Env, reason: &str) -> Done {
    env.print(format!("Failure [{reason}]\n"))?;
    Ok(1)
}

/// Writes `size` bytes of an input, or all of it, into a new file. Gives their number.
fn save(env: &Env, input: &Input, size: Option<u64>, path: &str) -> Result<Result<u64, String>, Stop> {
    let os = env.os();
    let bad = |e: bareapk_os::Errno| format!("INSTALL_FAILED_INSUFFICIENT_STORAGE: {path}: {}", e.message());
    let file = match os.open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0o644) {
        Ok(file) => file,
        Err(e) => return Ok(Err(bad(e))),
    };
    let mut buffer = vec![0; 1 << 20];
    let mut done = 0;
    let result = loop {
        env.check()?;
        let most = size.map_or(buffer.len() as u64, |s| (s - done).min(buffer.len() as u64)) as usize;
        let count = match input.read(&mut buffer[..most]) {
            Ok(count) => count,
            Err(e) => break Err(format!("INSTALL_FAILED_INTERNAL_ERROR: the input cannot be read: {e}")),
        };
        if count == 0 {
            break match size {
                Some(size) if done < size => {
                    Err(format!("INSTALL_FAILED_INVALID_APK: only {done} of {size} bytes came"))
                }
                _ => Ok(done),
            };
        }
        let mut data = &buffer[..count];
        while !data.is_empty() {
            match os.write(file, data) {
                Ok(n) => data = &data[n..],
                Err(e) => {
                    // The error of the write says more than one of the close.
                    let _ = os.close(file);
                    return Ok(Err(bad(e)));
                }
            }
        }
        done += count as u64;
    };
    Ok(os.close(file).map_err(bad).and(result))
}

fn names(env: &Env, folder: &str) -> Vec<String> {
    let mut all = env.names_in(folder);
    all.retain(|name| name.ends_with(".apk"));
    all.sort();
    all
}

fn remove(env: &Env, folder: &str) {
    let os = env.os();
    // What stays is found again by the next command and does no harm.
    for name in names(env, folder).iter().map(String::as_str).chain([DOWNGRADE, GRANT]) {
        let _ = os.unlinkat(AT_FDCWD, format!("{folder}/{name}"), 0);
    }
    let _ = os.unlinkat(AT_FDCWD, folder, AT_REMOVEDIR);
}

/// Makes a session and gives its number.
fn create(env: &Env, wish: &Wish) -> Result<u32, String> {
    let os = env.os();
    let bad =
        |e: bareapk_os::Errno| format!("INSTALL_FAILED_INSUFFICIENT_STORAGE: {FOLDER}: {}", e.message());
    // It can be there from the last time.
    let _ = os.mkdirat(AT_FDCWD, FOLDER, 0o755);
    let number = (1..=u32::MAX).find_map(|n| match os.mkdirat(AT_FDCWD, format!("{FOLDER}/{n}"), 0o755) {
        Ok(()) => Some(Ok(n)),
        Err(e) if e == bareapk_os::Errno::EEXIST => None,
        Err(e) => Some(Err(bad(e))),
    });
    let number = number.unwrap_or_else(|| Err("INSTALL_FAILED_INTERNAL_ERROR: too many sessions".into()))?;
    for (_, name) in [(wish.downgrade, DOWNGRADE), (wish.grant, GRANT)].iter().filter(|(is_on, _)| *is_on) {
        let path = format!("{FOLDER}/{number}/{name}");
        let file = os.open(path, O_WRONLY | O_CREAT | O_CLOEXEC, 0o644).map_err(bad)?;
        os.close(file).map_err(bad)?;
    }
    Ok(number)
}

/// Adds a file to a session. `from` is `-` for the input of the command.
fn add(
    env: &Env,
    number: u32,
    name: &str,
    from: &str,
    size: Option<u64>,
) -> Result<Result<u64, String>, Stop> {
    let plain: String = name.chars().map(|c| if c == '/' { '_' } else { c }).collect();
    let plain = plain.strip_suffix(".apk").unwrap_or(&plain);
    let to = format!("{FOLDER}/{number}/{plain}.apk");
    if from == "-" {
        return save(env, &env.io.input.clone(), size, &to);
    }
    let path = env.path(from);
    match env.os().open(&path, O_CLOEXEC, 0) {
        Ok(fd) => save(env, &Input::file(env.os(), fd), None, &to),
        Err(e) => Ok(Err(format!("INSTALL_FAILED_INVALID_URI: {path}: {}", e.message()))),
    }
}

/// Installs the files of a session and removes it.
fn commit(env: &mut Env, number: u32) -> Done {
    let folder = format!("{FOLDER}/{number}");
    let files: Vec<String> = names(env, &folder).iter().map(|n| format!("{folder}/{n}")).collect();
    let has = |name: &str| env.os().stat(format!("{folder}/{name}")).is_ok();
    let (downgrade, grant) = (has(DOWNGRADE), has(GRANT));
    let result = if files.is_empty() {
        Err(format!("INSTALL_FAILED_INVALID_APK: session {number} has no files"))
    } else {
        env.device.install(&files, downgrade, grant)
    };
    remove(env, &folder);
    match result {
        Ok(()) => env.print("Success\n").map(|()| 0),
        Err(reason) => failure(env, &reason),
    }
}

pub(super) fn run(env: &mut Env, command: &str, arguments: &[String]) -> Done {
    if !["shell", "root"].contains(&env.user.name) {
        return failure(env, "INSTALL_FAILED_INTERNAL_ERROR: an app cannot install others here");
    }
    let wish = read(arguments);
    let word = |at: usize| wish.words.get(at).map(String::as_str);
    let number = word(0).and_then(|n| n.parse::<u32>().ok());
    match (command, number) {
        ("install", _) => {
            let from = word(0).unwrap_or("-");
            if from == "-" && wish.size.is_none() {
                return env.fail(1, "Error: must either specify a package size or an APK file");
            }
            let added = match create(env, &wish) {
                Ok(number) => {
                    let size = add(env, number, "base", from, wish.size)?;
                    if size.is_err() {
                        remove(env, &format!("{FOLDER}/{number}"));
                    }
                    size.map(|_| number)
                }
                Err(reason) => Err(reason),
            };
            match added {
                Ok(number) => commit(env, number),
                Err(reason) => failure(env, &reason),
            }
        }
        ("install-create", _) => match create(env, &wish) {
            Ok(number) => {
                env.print(format!("Success: created install session [{number}]\n"))?;
                Ok(0)
            }
            Err(reason) => failure(env, &reason),
        },
        ("install-write", Some(number)) => {
            let Some(name) = word(1).map(str::to_owned) else {
                return env.fail(1, "Error: a name for the split is missing");
            };
            match add(env, number, &name, word(2).unwrap_or("-"), wish.size)? {
                Ok(size) => env.print(format!("Success: streamed {size} bytes\n")).map(|()| 0),
                Err(reason) => failure(env, &reason),
            }
        }
        ("install-commit", Some(number)) => commit(env, number),
        ("install-abandon", Some(number)) => {
            remove(env, &format!("{FOLDER}/{number}"));
            env.print("Success\n").map(|()| 0)
        }
        _ => env.fail(1, "Error: the number of the session is missing"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_have_values() {
        let read = |text: &str| read(&text.split(' ').map(String::from).collect::<Vec<_>>());
        let streamed = read("-r -t --user 0 -S 1234 -d");
        assert_eq!(streamed, Wish { downgrade: true, size: Some(1234), ..Wish::default() });
        let named = read("-g -i com.x -r /data/a.apk");
        assert_eq!((named.grant, named.words), (true, vec!["/data/a.apk".to_owned()]));
        assert_eq!(read("-S 10 7 base.apk -").words, ["7", "base.apk", "-"]);
    }
}
