//! Commands that make, move, copy and remove files.

use bareapk_os::abi::{AT_FDCWD, AT_REMOVEDIR, O_CLOEXEC, O_CREAT, O_EXCL, O_RDONLY, O_WRONLY, SEEK_SET};
use bareapk_os::{Errno, Time};

use super::each_input;
use crate::io::{Done, Lines, Stop};
use crate::options::{Options, read_number};
use crate::run::Env;

/// Reports an error of one file, as all commands do.
fn report(env: &Env, command: &str, file: &str, error: Errno) -> i32 {
    env.complain(format!("{command}: {file}: {}", error.message()));
    1
}

fn name_of(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
}

fn is_folder(env: &Env, path: &str) -> bool {
    env.stat(path).is_ok_and(|s| s.is_dir())
}

pub(super) fn mkdir(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "mkdir", arguments, "vpm:", &[("parents", 'p')])?;
    let mode = options.value('m').and_then(|m| u32::from_str_radix(m, 8).ok()).unwrap_or(0o777);
    if options.rest.is_empty() {
        return env.fail(1, "mkdir: Needs 1 argument");
    }
    let mut code = 0;
    for folder in &options.rest {
        let path = env.path(folder);
        let made = if options.has('p') {
            let mut part = String::new();
            let mut done = Ok(());
            for name in path.split('/').filter(|n| !n.is_empty()) {
                part = format!("{part}/{name}");
                if done.is_ok() && !is_folder(env, &part) {
                    done = env.os().mkdirat(AT_FDCWD, &part, mode);
                }
            }
            done
        } else {
            env.os().mkdirat(AT_FDCWD, &path, mode)
        };
        if let Err(e) = made {
            code = report(env, "mkdir", &format!("'{folder}'"), e);
        }
    }
    Ok(code)
}

pub(super) fn rmdir(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "rmdir", arguments, "p", &[])?;
    let mut code = 0;
    for folder in &options.rest {
        if let Err(e) = env.os().unlinkat(AT_FDCWD, env.path(folder), AT_REMOVEDIR) {
            code = report(env, "rmdir", folder, e);
        }
    }
    Ok(code)
}

/// Removes a file or a folder with everything in it.
pub(super) fn remove(env: &Env, path: &str) -> Result<(), Errno> {
    if env.check().is_err() {
        return Err(Errno::EINTR);
    }
    let stat = env.lstat(path)?;
    if !stat.is_dir() {
        return env.os().unlinkat(AT_FDCWD, env.path(path), 0);
    }
    for name in env.read_folder(path)? {
        remove(env, &format!("{path}/{name}"))?;
    }
    env.os().unlinkat(AT_FDCWD, env.path(path), AT_REMOVEDIR)
}

pub(super) fn rm(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "rm", arguments, "fiRrv", &[("force", 'f'), ("recursive", 'r')])?;
    let mut code = 0;
    for file in &options.rest {
        let path = env.path(file);
        if path == "/" {
            code = env.fail(1, "rm: the root folder stays")?;
            continue;
        }
        let deep = options.has('r') || options.has('R');
        match env.lstat(&path) {
            Err(_) if options.has('f') => continue,
            Err(e) => code = report(env, "rm", file, e),
            Ok(stat) if stat.is_dir() && !deep => code = report(env, "rm", file, Errno::EISDIR),
            Ok(_) => match remove(env, &path) {
                Ok(()) if options.has('v') => env.print(format!("rm '{file}'\n"))?,
                Ok(()) => {}
                Err(e) => code = report(env, "rm", file, e),
            },
        }
    }
    Ok(code)
}

struct Copy {
    deep: bool,
    keep: bool,
    force: bool,
    loud: bool,
}

impl Copy {
    /// Copies one file or folder. Errors of parts are reported, and the rest goes on.
    fn run(&self, env: &Env, from: &str, to: &str, depth: usize) -> Result<i32, Stop> {
        env.check()?;
        let os = env.os();
        let stat = match env.stat(from) {
            Ok(stat) => stat,
            Err(e) => return Ok(report(env, "cp", from, e)),
        };
        if stat.is_dir() {
            if !self.deep {
                return Ok(report(env, "cp", from, Errno::EISDIR));
            }
            if depth > 100 || env.named_path(to).starts_with(&format!("{}/", env.named_path(from))) {
                return env.fail(1, format!("cp: '{to}' lies in '{from}'"));
            }
            if !is_folder(env, to)
                && let Err(e) = os.mkdirat(AT_FDCWD, env.path(to), stat.mode & 0o777 | 0o700)
            {
                return Ok(report(env, "cp", to, e));
            }
            let mut code = 0;
            for name in env.names_in(from) {
                code |= self.run(env, &format!("{from}/{name}"), &format!("{to}/{name}"), depth + 1)?;
            }
            return Ok(code);
        }
        let input = match env.open(from) {
            Ok(input) => input,
            Err(e) => return Ok(report(env, "cp", from, e)),
        };
        if self.force {
            // What cannot be removed is written over, or gives the error below.
            let _ = os.unlinkat(AT_FDCWD, env.path(to), 0);
        }
        let output = match env.create(to, false) {
            Ok(output) => output,
            Err(e) => return Ok(report(env, "cp", to, e)),
        };
        let mut buffer = vec![0; 128 << 10];
        loop {
            env.check()?;
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if output.write(&buffer[..count]).is_err() {
                        return Ok(report(env, "cp", to, Errno::ENOSPC));
                    }
                }
                Err(e) => return env.fail(1, format!("cp: {from}: {e}")),
            }
        }
        drop(output);
        if self.keep {
            // Files on the shared storage have no rights of their own.
            let _ = os.chmod(env.path(to), stat.mode & 0o7777);
            let _ = os.utimensat(AT_FDCWD, env.path(to), Some(stat.atime), Some(stat.mtime), 0);
        }
        if self.loud {
            env.print(format!("cp '{from}'\n"))?;
        }
        Ok(0)
    }
}

/// The place of a file that goes to `to`: in it, if that is a folder.
fn place(env: &Env, from: &str, to: &str) -> String {
    if is_folder(env, to) {
        format!("{}/{}", to.trim_end_matches('/'), name_of(&env.path(from)))
    } else {
        to.to_owned()
    }
}

/// Takes the last argument, or that of `-t`, as the target, which must be a folder for several files.
fn target(env: &Env, command: &str, options: &mut Options) -> Result<String, Stop> {
    let to = match options.value('t') {
        Some(folder) => folder.to_owned(),
        None => options.rest.pop().unwrap_or_default(),
    };
    if options.rest.is_empty() {
        env.complain(format!("{command}: Needs 2 arguments"));
        return Err(Stop::Exit(1));
    }
    if options.rest.len() > 1 && !is_folder(env, &to) {
        env.complain(format!("{command}: '{to}' not directory"));
        return Err(Stop::Exit(1));
    }
    Ok(to)
}

pub(super) fn cp(env: &mut Env, arguments: &[String]) -> Done {
    let long = [("recursive", 'r'), ("archive", 'a'), ("force", 'f')];
    let mut options = Options::read(env, "cp", arguments, "adfHiLlnPpRrsTuvFDt:", &long)?;
    let to = target(env, "cp", &mut options)?;
    let copy = Copy {
        deep: ['r', 'R', 'a'].iter().any(|c| options.has(*c)),
        keep: options.has('p') || options.has('a'),
        force: options.has('F'),
        loud: options.has('v'),
    };
    let mut code = 0;
    for from in &options.rest {
        let to = place(env, from, &to);
        if options.has('n') && env.lstat(&to).is_ok() {
            continue;
        }
        if env.path(from) == env.path(&to) {
            code = env.fail(1, format!("cp: '{from}' is '{to}'"))?;
            continue;
        }
        code |= copy.run(env, from, &to, 0)?;
    }
    Ok(code)
}

pub(super) fn mv(env: &mut Env, arguments: &[String]) -> Done {
    let mut options = Options::read(env, "mv", arguments, "finvTt:", &[("force", 'f')])?;
    let to = target(env, "mv", &mut options)?;
    let mut code = 0;
    for from in &options.rest {
        let to = place(env, from, &to);
        if options.has('n') && env.lstat(&to).is_ok() {
            continue;
        }
        match env.os().rename(env.path(from), env.path(&to)) {
            Ok(()) => {}
            // Another file system takes a copy.
            Err(e) if e == Errno::EXDEV => {
                let copy = Copy { deep: true, keep: true, force: false, loud: false };
                match copy.run(env, from, &to, 0)? {
                    0 => {
                        if let Err(e) = remove(env, from) {
                            code = report(env, "mv", from, e);
                        }
                    }
                    failed => code = failed,
                }
            }
            Err(e) => code = report(env, "mv", &format!("bad '{from}'"), e),
        }
        if options.has('v') && code == 0 {
            env.print(format!("mv '{from}'\n"))?;
        }
    }
    Ok(code)
}

pub(super) fn ln(env: &mut Env, arguments: &[String]) -> Done {
    let mut options = Options::read(env, "ln", arguments, "sfnvrTt:", &[("symbolic", 's'), ("force", 'f')])?;
    if options.rest.len() == 1 {
        options.rest.push(".".into());
    }
    let to = target(env, "ln", &mut options)?;
    let mut code = 0;
    for from in &options.rest {
        let place = if options.has('n') && env.lstat(&to).is_ok_and(|s| !s.is_dir()) {
            to.clone()
        } else {
            place(env, from, &to)
        };
        let path = env.path(&place);
        if options.has('f') {
            // If it cannot be removed, making the link gives the error.
            let _ = env.os().unlinkat(AT_FDCWD, &path, 0);
        }
        let done = if options.has('s') {
            env.os().symlink(from, &path)
        } else {
            env.os().linkat(AT_FDCWD, env.path(from), AT_FDCWD, &path, 0)
        };
        if let Err(e) = done {
            code = report(env, "ln", &format!("cannot create link from '{from}' to '{place}'"), e);
        }
    }
    Ok(code)
}

/// The rights that `u+x,go-w` or `755` make of old ones.
pub(super) fn new_mode(text: &str, old: u32, is_folder: bool) -> Option<u32> {
    if let Ok(mode) = u32::from_str_radix(text, 8) {
        return (mode <= 0o7777).then_some(mode);
    }
    let mut mode = old & 0o7777;
    for part in text.split(',') {
        let at = part.find(['+', '-', '='])?;
        let (who, mut rest) = part.split_at(at);
        let mut mask = 0;
        for letter in who.chars() {
            mask |= match letter {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                'a' => 0o777,
                _ => return None,
            };
        }
        let mask = if who.is_empty() { 0o777 } else { mask };
        while let Some(sign) = rest.chars().next() {
            let end = rest[1..].find(['+', '-', '=']).map_or(rest.len(), |i| i + 1);
            let mut bits = 0;
            for letter in rest[1..end].chars() {
                bits |= match letter {
                    'r' => 0o444,
                    'w' => 0o222,
                    'x' => 0o111,
                    'X' if is_folder || old & 0o111 != 0 => 0o111,
                    'X' => 0,
                    's' => 0o6000,
                    't' => 0o1000,
                    _ => return None,
                };
            }
            let bits = bits & (mask | 0o7000);
            match sign {
                '+' => mode |= bits,
                '-' => mode &= !bits,
                _ => mode = mode & !mask | bits,
            }
            rest = &rest[end..];
        }
    }
    Some(mode)
}

pub(super) fn chmod(env: &mut Env, arguments: &[String]) -> Done {
    // `-x` is no option here but takes a right away.
    let deep = arguments.first().is_some_and(|a| a == "-R" || a == "-Rf" || a == "-fR");
    let rest = arguments.get(usize::from(deep)..).unwrap_or_default();
    let Some((mode, files)) = rest.split_first().filter(|(_, files)| !files.is_empty()) else {
        return env.fail(1, "chmod: Needs 2 arguments");
    };
    let mut code = 0;
    let mut waiting: Vec<String> = files.to_vec();
    while let Some(file) = waiting.pop() {
        env.check()?;
        let stat = match env.stat(&file) {
            Ok(stat) => stat,
            Err(e) => {
                code = report(env, "chmod", &file, e);
                continue;
            }
        };
        let Some(new) = new_mode(mode, stat.mode, stat.is_dir()) else {
            return env.fail(1, format!("chmod: bad mode '{mode}'"));
        };
        if let Err(e) = env.os().chmod(env.path(&file), new) {
            code = report(env, "chmod", &file, e);
        }
        if deep && stat.is_dir() {
            waiting.extend(env.names_in(&file).into_iter().map(|n| format!("{file}/{n}")));
        }
    }
    Ok(code)
}

/// All files belong to the app, and only `root` could give them to others.
pub(super) fn chown(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "chown", arguments, "RHLPhfv", &[])?;
    let mut code = 0;
    for file in options.rest.iter().skip(1) {
        if let Err(e) = env.lstat(file) {
            code = report(env, "chown", file, e);
        }
    }
    Ok(code)
}

pub(super) fn touch(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "touch", arguments, "acd:mr:t:h", &[("date", 'd'), ("reference", 'r')])?;
    let mut time = None;
    if let Some(file) = options.value('r') {
        match env.stat(file) {
            Ok(stat) => time = Some(stat.mtime),
            Err(e) => return Ok(report(env, "touch", file, e)),
        }
    } else if let Some(text) = options.value('d').or(options.value('t')) {
        let Some(sec) = super::system::read_date(text) else {
            return env.fail(1, format!("touch: bad date '{text}'"));
        };
        time = Some(Time { sec, nsec: 0 });
    }
    let now = super::system::now(env);
    let mut code = 0;
    for file in &options.rest {
        let path = env.path(file);
        if env.stat(&path).is_err() {
            if options.has('c') {
                continue;
            }
            let made = env.os().open(&path, O_WRONLY | O_CREAT | O_CLOEXEC, 0o666);
            if let Err(e) = made.and_then(|fd| env.os().close(fd)) {
                code = report(env, "touch", &format!("'{file}'"), e);
                continue;
            }
        }
        if let Err(e) =
            env.os().utimensat(AT_FDCWD, &path, Some(time.unwrap_or(now)), Some(time.unwrap_or(now)), 0)
        {
            code = report(env, "touch", &format!("'{file}'"), e);
        }
    }
    Ok(code)
}

pub(super) fn truncate(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "truncate", arguments, "cs:", &[("size", 's')])?;
    let Some(size) = options.value('s').map(str::to_owned) else { return env.fail(1, "truncate: Needs -s") };
    let (sign, number) = match size.strip_prefix(['+', '-']) {
        Some(rest) => (size.chars().next(), rest),
        None => (None, size.as_str()),
    };
    let Some(number) = read_number(number) else {
        return env.fail(1, format!("truncate: bad size '{size}'"));
    };
    let mut code = 0;
    for file in &options.rest {
        let path = env.path(file);
        let old = env.stat(&path).map_or(0, |s| s.size);
        let new = match sign {
            Some('+') => old + number,
            Some(_) => (old - number).max(0),
            None => number,
        };
        let done = env
            .os()
            .open(&path, O_WRONLY | O_CREAT | O_CLOEXEC, 0o666)
            .and_then(|fd| env.os().close(fd))
            .and_then(|()| env.os().truncate(&path, new));
        if let Err(e) = done {
            code = report(env, "truncate", file, e);
        }
    }
    Ok(code)
}

pub(super) fn readlink(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "readlink", arguments, "fnmeqs", &[("canonicalize", 'f')])?;
    if options.has('f') || options.has('e') || options.has('m') {
        return realpath(env, &options.rest);
    }
    let mut code = 0;
    for file in &options.rest {
        match env.os().readlink(env.path(file)) {
            Ok(target) => {
                let end = if options.has('n') { "" } else { "\n" };
                env.print(format!("{}{end}", String::from_utf8_lossy(&target)))?;
            }
            Err(_) => code = 1,
        }
    }
    Ok(code)
}

/// Follows all links of a path. Gives an error if something in front of the last part is not there.
fn real(env: &Env, path: &str) -> Result<String, Errno> {
    let mut waiting: Vec<String> = env.path(path).split('/').rev().map(str::to_owned).collect();
    let (mut out, mut links) = (String::new(), 0);
    while let Some(part) = waiting.pop() {
        match part.as_str() {
            "" | "." => continue,
            ".." => {
                out.truncate(out.rfind('/').unwrap_or(0));
                continue;
            }
            _ => {}
        }
        let next = format!("{out}/{part}");
        match env.lstat(&next) {
            Ok(stat) if stat.mode & 0o170_000 == 0o120_000 => {
                links += 1;
                if links > 40 {
                    return Err(Errno::ELOOP);
                }
                let target = String::from_utf8_lossy(&env.os().readlink(&next)?).into_owned();
                if target.starts_with('/') {
                    out.clear();
                }
                waiting.extend(target.split('/').rev().map(str::to_owned));
            }
            Ok(_) => out = next,
            Err(_) if waiting.iter().all(|p| p.is_empty()) => out = next,
            Err(e) => return Err(e),
        }
    }
    Ok(if out.is_empty() { "/".into() } else { out })
}

pub(super) fn realpath(env: &mut Env, arguments: &[String]) -> Done {
    let mut code = 0;
    for file in arguments.iter().filter(|a| !a.starts_with('-')) {
        match real(env, file) {
            Ok(path) => env.print(format!("{path}\n"))?,
            Err(e) => code = report(env, "realpath", file, e),
        }
    }
    Ok(code)
}

pub(super) fn mktemp(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "mktemp", arguments, "dqtup:", &[("directory", 'd'), ("tmpdir", 'p')])?;
    let folder =
        options.value('p').map(str::to_owned).or_else(|| env.get("TMPDIR")).unwrap_or_else(|| "/tmp".into());
    let pattern = options.rest.first().cloned().unwrap_or_else(|| "tmp.XXXXXXXXXX".into());
    let is_whole = pattern.contains('/')
        || (!options.rest.is_empty() && !options.has('t') && options.value('p').is_none());
    let pattern = if is_whole { pattern } else { format!("{folder}/{pattern}") };
    let stem = pattern.trim_end_matches('X');
    let count = pattern.len() - stem.len();
    if count < 3 {
        return env.fail(1, "mktemp: need XXXXXX in template");
    }
    const LETTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    for turn in 0..100u64 {
        let mut state = env.os().monotonic_nanos() as u64 ^ turn.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let name: String = (0..count)
            .map(|_| {
                state = (state ^ (state >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9).wrapping_add(1);
                char::from(LETTERS[(state >> 40) as usize % LETTERS.len()])
            })
            .collect();
        let file = format!("{stem}{name}");
        let path = env.path(&file);
        let made = if options.has('u') {
            Ok(())
        } else if options.has('d') {
            env.os().mkdirat(AT_FDCWD, &path, 0o700)
        } else {
            let flags = O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC;
            env.os().open(&path, flags, 0o600).and_then(|fd| env.os().close(fd))
        };
        match made {
            Ok(()) => {
                env.print(format!("{file}\n"))?;
                return Ok(0);
            }
            Err(e) if e == Errno::EEXIST => {}
            Err(e) => return Ok(report(env, "mktemp", &format!("Failed to create {pattern}"), e)),
        }
    }
    env.fail(1, "mktemp: no free name")
}

pub(super) fn cmp(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "cmp", arguments, "lsn:", &[])?;
    let [first, second] = &options.rest[..] else { return env.fail(2, "cmp: Needs 2 arguments") };
    let mut data = Vec::new();
    for file in [first, second] {
        match env.open(file).map(|input| input.all()) {
            Ok(Ok(bytes)) => data.push(bytes),
            Ok(Err(e)) => return env.fail(2, format!("cmp: {file}: {e}")),
            Err(e) => {
                report(env, "cmp", file, e);
                return Ok(2);
            }
        }
    }
    let differs = data[0].iter().zip(&data[1]).position(|(a, b)| a != b);
    let loud = !options.has('s');
    match differs {
        Some(at) => {
            if loud {
                let line = data[0][..at].iter().filter(|b| **b == b'\n').count() + 1;
                env.print(format!("{first} {second} differ: char {}, line {line}\n", at + 1))?;
            }
            Ok(1)
        }
        None if data[0].len() != data[1].len() => {
            let shorter = if data[0].len() < data[1].len() { first } else { second };
            if loud { env.fail(1, format!("cmp: EOF on {shorter}")) } else { Ok(1) }
        }
        None => Ok(0),
    }
}

/// Longer files are compared as a whole, because the table for their lines would be too large.
const MOST_LINES: usize = 4000;

/// `diff` in the form of `diff -u`, with the whole files as context, and `diff -q`.
pub(super) fn diff(env: &mut Env, arguments: &[String]) -> Done {
    let options =
        Options::read(env, "diff", arguments, "abBdiqrstTuwNU:", &[("brief", 'q'), ("unified", 'u')])?;
    let [first, second] = &options.rest[..] else { return env.fail(2, "diff: Needs 2 arguments") };
    let mut files = Vec::new();
    for file in [first, second] {
        match env.open(file) {
            Ok(input) => {
                let mut lines = Lines::new(input);
                files.push(std::iter::from_fn(|| lines.next()).collect::<Vec<_>>());
            }
            Err(e) => {
                report(env, "diff", file, e);
                return Ok(2);
            }
        }
    }
    let (b, a) = (files.pop().unwrap_or_default(), files.pop().unwrap_or_default());
    if a == b {
        return Ok(0);
    }
    if options.has('q') || a.len() > MOST_LINES || b.len() > MOST_LINES {
        env.print(format!("Files {first} and {second} differ\n"))?;
        return Ok(1);
    }
    // Lengths of the longest common rest, from each place on.
    let width = b.len() + 1;
    let mut table = vec![0u16; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i * width + j] = if a[i] == b[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut out = format!("--- {first}\n+++ {second}\n@@ -1,{} +1,{} @@\n", a.len(), b.len()).into_bytes();
    let (mut i, mut j) = (0, 0);
    let mut add = |sign: u8, line: &[u8]| {
        out.push(sign);
        out.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            out.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    };
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            add(b' ', &a[i]);
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || table[(i + 1) * width + j] >= table[i * width + j + 1]) {
            add(b'-', &a[i]);
            i += 1;
        } else {
            add(b'+', &b[j]);
            j += 1;
        }
    }
    env.print(out)?;
    Ok(1)
}

pub(super) fn split(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "split", arguments, "a:b:l:", &[("bytes", 'b'), ("lines", 'l')])?;
    let bytes = options.number(env, "split", 'b', 0)?.max(0) as usize;
    let lines = options.number(env, "split", 'l', 1000)?.max(1) as usize;
    let prefix = options.rest.get(1).map_or("x", String::as_str).to_owned();
    let input: Vec<String> = options.rest.iter().take(1).cloned().collect();
    each_input(env, "split", &input, |_, input| {
        let data = input.all().unwrap_or_default();
        let pieces: Vec<&[u8]> = if bytes > 0 {
            data.chunks(bytes).collect()
        } else {
            let all: Vec<&[u8]> = data.split_inclusive(|b| *b == b'\n').collect();
            let mut at = 0;
            all.chunks(lines)
                .map(|chunk| {
                    let length: usize = chunk.iter().map(|l| l.len()).sum();
                    at += length;
                    &data[at - length..at]
                })
                .collect()
        };
        for (i, piece) in pieces.into_iter().enumerate() {
            let name = [i / 26 % 26, i % 26].map(|n| char::from(b'a' + n as u8)).iter().collect::<String>();
            match env.create(&format!("{prefix}{name}"), false) {
                Ok(output) => output.write(piece)?,
                Err(e) => return Err(Stop::Exit(report(env, "split", &prefix, e))),
            }
        }
        Ok(())
    })
}

pub(super) fn dd(env: &mut Env, arguments: &[String]) -> Done {
    let value = |name: &str| arguments.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('='));
    let number = |name: &str| value(name).and_then(read_number);
    let block = number("bs").or(number("ibs")).unwrap_or(512).clamp(1, 64 << 20) as usize;
    let (count, skip, seek) = (number("count"), number("skip").unwrap_or(0), number("seek").unwrap_or(0));
    let start = std::time::Instant::now();
    let input = match value("if") {
        Some(file) => match env.os().open(env.path(file), O_RDONLY | O_CLOEXEC, 0) {
            Ok(fd) => {
                // A stream that cannot jump is read from its start.
                let _ = env.os().lseek(fd, skip.saturating_mul(block as i64), SEEK_SET);
                crate::io::Input::file(env.os(), fd)
            }
            Err(e) => return Ok(report(env, "dd", file, e)),
        },
        None => env.io.input.clone(),
    };
    let output = match value("of") {
        Some(file) => {
            let keeps = seek > 0 || value("conv").is_some_and(|c| c.contains("notrunc"));
            if !keeps {
                match env.create(file, false) {
                    Ok(output) => output,
                    Err(e) => return Ok(report(env, "dd", file, e)),
                }
            } else {
                match env.os().open(env.path(file), O_WRONLY | O_CREAT | O_CLOEXEC, 0o666) {
                    Ok(fd) => {
                        let _ = env.os().lseek(fd, seek.saturating_mul(block as i64), SEEK_SET);
                        crate::io::Output::file(env.os(), fd)
                    }
                    Err(e) => return Ok(report(env, "dd", file, e)),
                }
            }
        }
        None => env.io.output.clone(),
    };
    let (mut whole, mut part, mut total) = (0u64, 0u64, 0u64);
    let mut buffer = vec![0; block];
    while count.is_none_or(|c| ((whole + part) as i64) < c) {
        env.check()?;
        let mut length = 0;
        while length < block {
            match input.read(&mut buffer[length..]) {
                Ok(read) if read > 0 => length += read,
                _ => break,
            }
        }
        if length == 0 {
            break;
        }
        output.write(&buffer[..length])?;
        if length == block {
            whole += 1
        } else {
            part += 1
        }
        total += length as u64;
    }
    if value("status") != Some("none") {
        let seconds = start.elapsed().as_secs_f64();
        env.complain(format!(
            "{whole}+{part} records in\n{whole}+{part} records out\n{total} bytes copied, {seconds:.3} s"
        ));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_modes() {
        let mode = |text: &str| new_mode(text, 0o644, false);
        assert_eq!(
            [mode("755"), mode("u+x"), mode("a-r"), mode("go=")],
            [0o755, 0o744, 0o200, 0o600].map(Some)
        );
        assert_eq!([mode("+x"), mode("u=rwx,g+w"), mode("+X")], [0o755, 0o764, 0o644].map(Some));
        assert_eq!((mode("99999"), mode("z+x"), mode("u+q"), mode("")), (None, None, None, None));
        assert_eq!(new_mode("+X", 0o600, true), Some(0o711));
    }
}
