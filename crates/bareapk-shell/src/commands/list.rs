//! `ls`, `stat` and `du`.

use bareapk_os::Stat;

use crate::io::Done;
use crate::options::Options;
use crate::run::Env;

/// `-rw-r--r--` and the like.
fn mode_text(mode: u32) -> String {
    let kind = match mode & 0o170_000 {
        0o040_000 => 'd',
        0o120_000 => 'l',
        0o020_000 => 'c',
        0o060_000 => 'b',
        0o010_000 => 'p',
        0o140_000 => 's',
        _ => '-',
    };
    let mut out = String::from(kind);
    for (shift, special, letter) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = mode >> shift;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(match (bits & 1 != 0, mode & special != 0) {
            (true, true) => letter,
            (false, true) => letter.to_ascii_uppercase(),
            (true, false) => 'x',
            (false, false) => '-',
        });
    }
    out
}

/// The name of a user of the device.
pub(super) fn user_name(uid: u32) -> String {
    match uid {
        0 => "root".into(),
        1000 => "system".into(),
        1015 => "sdcard_rw".into(),
        1023 => "media_rw".into(),
        1077 => "external_storage".into(),
        1078 => "ext_data_rw".into(),
        2000 => "shell".into(),
        9997 => "everybody".into(),
        10_000..=19_999 => format!("u0_a{}", uid - 10_000),
        _ => uid.to_string(),
    }
}

/// `1.5K`, as `ls -h` writes sizes.
pub(super) fn human(size: u64) -> String {
    let (mut value, mut unit) = (size as f64, 0);
    while value >= 1024.0 && unit < 6 {
        value /= 1024.0;
        unit += 1;
    }
    let letter = ["", "K", "M", "G", "T", "P", "E"][unit];
    if unit == 0 || value >= 10.0 { format!("{value:.0}{letter}") } else { format!("{value:.1}{letter}") }
}

struct Entry {
    name: String,
    /// The whole path, for links.
    path: String,
    stat: Option<Stat>,
}

/// A size with room for its column.
fn lines(env: &Env, options: &Options, mut entries: Vec<Entry>) -> String {
    let size = |e: &Entry| e.stat.map_or(0, |s| s.size);
    let time = |e: &Entry| e.stat.map_or((0, 0), |s| (s.mtime.sec, s.mtime.nsec));
    if !options.has('U') && !options.has('f') {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        match options.last_of("tS") {
            Some('t') => entries.sort_by_key(|e| std::cmp::Reverse(time(e))),
            Some(_) => entries.sort_by_key(|e| std::cmp::Reverse(size(e))),
            None => {}
        }
    }
    if options.has('r') {
        entries.reverse();
    }
    let end_of = |e: &Entry| {
        let Some(stat) = e.stat else { return "" };
        match stat.mode & 0o170_000 {
            0o040_000 if options.has('p') || options.has('F') => "/",
            0o120_000 if options.has('F') => "@",
            0o100_000 if options.has('F') && stat.mode & 0o111 != 0 => "*",
            _ => "",
        }
    };
    let is_long = ['l', 'o', 'g', 'n'].iter().any(|c| options.has(*c));
    if !is_long {
        let rows = entries.iter().map(|e| {
            let inode =
                if options.has('i') { format!("{} ", e.stat.map_or(0, |s| s.ino)) } else { String::new() };
            let blocks = if options.has('s') {
                format!("{} ", e.stat.map_or(0, |s| s.blocks / 2))
            } else {
                String::new()
            };
            format!("{inode}{blocks}{}{}", e.name, end_of(e))
        });
        let mut out = rows.collect::<Vec<_>>().join(if options.has('m') { ", " } else { "\n" });
        if !out.is_empty() {
            out.push('\n');
        }
        return out;
    }
    let mut rows = Vec::new();
    let mut total = 0;
    for e in &entries {
        let Some(stat) = e.stat else {
            rows.push([
                "??????????".into(),
                "?".into(),
                "?".into(),
                "?".into(),
                "?".into(),
                "?".into(),
                e.name.clone(),
            ]);
            continue;
        };
        total += stat.blocks / 2;
        let name = |id: u32| if options.has('n') { id.to_string() } else { user_name(id) };
        let size = if options.has('h') { human(stat.size as u64) } else { stat.size.to_string() };
        let time = super::system::local_time(env, stat.mtime.sec).format("%Y-%m-%d %H:%M");
        let mut shown = format!("{}{}", e.name, end_of(e));
        if stat.mode & 0o170_000 == 0o120_000
            && let Ok(target) = env.os().readlink(&e.path)
        {
            shown = format!("{shown} -> {}", String::from_utf8_lossy(&target));
        }
        rows.push([
            mode_text(stat.mode),
            stat.nlink.to_string(),
            name(stat.uid),
            name(stat.gid),
            size,
            time,
            shown,
        ]);
    }
    let width = |column: usize| rows.iter().map(|r| r[column].len()).max().unwrap_or(0);
    let widths = [0, 1, 2, 3, 4].map(width);
    let mut out = if options.has('d') { String::new() } else { format!("total {total}\n") };
    for (row, e) in rows.iter().zip(&entries) {
        if options.has('i') {
            out += &format!("{:>7} ", e.stat.map_or(0, |s| s.ino));
        }
        let [mode, links, user, group, size, time, name] = row;
        out += &format!(
            "{mode} {links:>w1$} {user:<w2$} {group:<w3$} {size:>w4$} {time} {name}\n",
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4]
        );
    }
    out
}

pub(super) fn ls(env: &mut Env, arguments: &[String]) -> Done {
    let long =
        [("all", 'a'), ("almost-all", 'A'), ("color", 'N'), ("human-readable", 'h'), ("recursive", 'R')];
    let options = Options::read(env, "ls", arguments, "1ACFHLNRSUZacdfghiklmnopqrstux", &long)?;
    let named = if options.rest.is_empty() { vec![".".to_owned()] } else { options.rest.clone() };
    let (mut files, mut folders, mut code) = (Vec::new(), Vec::new(), 0);
    for name in named {
        let is_programs = is_programs(env, &name);
        // A link is followed when it is named, but not with `-l` or `-d`.
        let follow = !(options.has('l') || options.has('d')) || name.ends_with('/') || options.has('L');
        let stat = if follow { env.stat(&name) } else { env.lstat(&name) };
        match stat {
            Ok(stat) if stat.is_dir() && !options.has('d') => folders.push(name),
            Err(_) if is_programs => folders.push(name),
            Ok(stat) => files.push(Entry { path: env.path(&name), name, stat: Some(stat) }),
            Err(e) => code = env.fail(1, format!("ls: {name}: {}", e.message()))?,
        }
    }
    let many = files.len() + folders.len() > 1 || options.has('R');
    let mut is_first = files.is_empty();
    if !files.is_empty() {
        // Files that were named have no sum above them.
        let out = lines(env, &options, files);
        let out = if out.starts_with("total ") {
            out.split_once('\n').map_or("", |(_, rest)| rest).to_owned()
        } else {
            out
        };
        env.print(out)?;
    }
    folders.reverse();
    while let Some(folder) = folders.pop() {
        env.check()?;
        let mut names = match env.read_folder(&folder) {
            Ok(names) => names,
            Err(_) if is_programs(env, &folder) => Vec::new(),
            Err(e) => {
                code = env.fail(1, format!("ls: {folder}: {}", e.message()))?;
                continue;
            }
        };
        if is_programs(env, &folder) {
            names.extend(super::names().map(str::to_owned));
            names.push("sh".into());
            names.dedup();
        }
        if options.has('a') || options.has('f') {
            names.extend([".".to_owned(), "..".to_owned()]);
        } else if !options.has('A') {
            names.retain(|n| !n.starts_with('.'));
        }
        let entries = names.into_iter().map(|name| {
            let path = env.path(&format!("{folder}/{name}"));
            let stat = if options.has('L') { env.stat(&path) } else { env.lstat(&path) };
            Entry { name, path, stat: stat.ok() }
        });
        let entries: Vec<Entry> = entries.collect();
        if options.has('R') {
            let mut inner: Vec<String> = entries
                .iter()
                .filter(|e| e.name != "." && e.name != ".." && e.stat.is_some_and(|s| s.is_dir()))
                .map(|e| format!("{}/{}", folder.trim_end_matches('/'), e.name))
                .collect();
            inner.sort();
            folders.extend(inner.into_iter().rev());
        }
        if many {
            let gap = if std::mem::take(&mut is_first) { "" } else { "\n" };
            env.print(format!("{gap}{folder}:\n"))?;
        }
        env.print(lines(env, &options, entries))?;
    }
    Ok(code)
}

/// The folder where the programs of this crate seem to be.
const PROGRAMS: [&str; 1] = ["/system/bin"];

/// If a folder is that of the programs, and the user may see what is in it.
fn is_programs(env: &Env, folder: &str) -> bool {
    env.user.uid < bareapk_os::FIRST_APP && PROGRAMS.contains(&env.path(folder).as_str())
}

pub(super) fn stat(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "stat", arguments, "tfLc:", &[("format", 'c')])?;
    if options.rest.is_empty() {
        return env.fail(1, "stat: Needs 1 argument");
    }
    let mut code = 0;
    for file in &options.rest {
        if options.has('f') {
            match env.os().statfs(env.path(file)) {
                Ok(s) => {
                    let format =
                        options.value('c').unwrap_or("Blocks: Total: %b Free: %f Available: %a, size %S");
                    let mut out = String::new();
                    let mut letters = format.chars();
                    while let Some(letter) = letters.next() {
                        if letter != '%' {
                            out.push(letter);
                            continue;
                        }
                        out += &match letters.next() {
                            Some('a') => s.bavail.to_string(),
                            Some('b') => s.blocks.to_string(),
                            Some('f') => s.bfree.to_string(),
                            Some('c') => s.files.to_string(),
                            Some('d') => s.ffree.to_string(),
                            Some('s' | 'S') => s.bsize.to_string(),
                            Some('n') => file.clone(),
                            Some('t') => format!("{:x}", s.kind),
                            other => other.map(String::from).unwrap_or_default(),
                        };
                    }
                    env.print(out + "\n")?;
                }
                Err(e) => code = env.fail(1, format!("stat: '{file}': {}", e.message()))?,
            }
            continue;
        }
        let stat = if options.has('L') { env.stat(file) } else { env.lstat(file) };
        let stat = match stat {
            Ok(stat) => stat,
            Err(e) => {
                code = env.fail(1, format!("stat: '{file}': {}", e.message()))?;
                continue;
            }
        };
        let default = "  File: %N\n  Size: %s\t Blocks: %b\t IO Blocks: %B\t%F\nDevice: %Dh/%dd\t Inode: %i\t \
                       Links: %h\nAccess: (0%a/%A)\tUid: (%5u/%8U)\tGid: (%5g/%8G)\nAccess: %x\nModify: %y\nChange: %z";
        env.print(described(env, options.value('c').unwrap_or(default), file, &stat) + "\n")?;
    }
    Ok(code)
}

fn described(env: &Env, format: &str, file: &str, stat: &Stat) -> String {
    let mut out = String::new();
    let mut letters = format.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter != '%' {
            out.push(letter);
            continue;
        }
        let mut width = 0;
        while let Some(digit) = letters.peek().and_then(|c| c.to_digit(10)) {
            width = (width * 10 + digit as usize).min(200);
            letters.next();
        }
        let time = |t: bareapk_os::Time| {
            let text = super::system::local_time(env, t.sec);
            format!("{}.{:09} {}", text.format("%Y-%m-%d %H:%M:%S"), t.nsec, text.format("%z"))
        };
        let kind = match stat.mode & 0o170_000 {
            0o040_000 => "directory",
            0o120_000 => "symbolic link",
            0o020_000 => "character device",
            0o060_000 => "block device",
            0o010_000 => "FIFO (named pipe)",
            0o140_000 => "socket",
            _ if stat.size == 0 => "regular empty file",
            _ => "regular file",
        };
        let text = match letters.next() {
            Some('a') => format!("{:o}", stat.mode & 0o7777),
            Some('A') => mode_text(stat.mode),
            Some('b') => stat.blocks.to_string(),
            Some('B') => "512".into(),
            Some('d') => stat.dev.to_string(),
            Some('D') => format!("{:x}", stat.dev),
            Some('f') => format!("{:x}", stat.mode),
            Some('F') => kind.into(),
            Some('g') => stat.gid.to_string(),
            Some('G') => user_name(stat.gid),
            Some('h') => stat.nlink.to_string(),
            Some('i') => stat.ino.to_string(),
            Some('n') => file.to_owned(),
            Some('N') => match env.os().readlink(env.path(file)) {
                Ok(target) => format!("'{file}' -> '{}'", String::from_utf8_lossy(&target)),
                Err(_) => format!("'{file}'"),
            },
            Some('o') => stat.blksize.to_string(),
            Some('s') => stat.size.to_string(),
            Some('u') => stat.uid.to_string(),
            Some('U') => user_name(stat.uid),
            Some('x') => time(stat.atime),
            Some('X') => stat.atime.sec.to_string(),
            Some('y') => time(stat.mtime),
            Some('Y') => stat.mtime.sec.to_string(),
            Some('z') => time(stat.ctime),
            Some('Z') => stat.ctime.sec.to_string(),
            Some(other) => format!("%{other}"),
            None => "%".into(),
        };
        out += &format!("{text:>width$}");
    }
    out
}

pub(super) fn du(env: &mut Env, arguments: &[String]) -> Done {
    let options =
        Options::read(env, "du", arguments, "d:aHLKkhmcsxlb", &[("max-depth", 'd'), ("summarize", 's')])?;
    let most = if options.has('s') { 0 } else { options.number(env, "du", 'd', i64::MAX)? };
    let named = if options.rest.is_empty() { vec![".".to_owned()] } else { options.rest.clone() };
    let show = |blocks: i64| {
        if options.has('h') {
            human(blocks as u64 * 512)
        } else if options.has('m') {
            (blocks + 2047).div_euclid(2048).to_string()
        } else if options.has('b') {
            (blocks * 512).to_string()
        } else {
            (blocks / 2).to_string()
        }
    };
    let (mut total, mut code) = (0, 0);
    for name in &named {
        // Each folder is on the list twice: to open it, and to print it after all that is in it.
        let mut waiting = vec![(name.clone(), 0i64, false)];
        let mut sums = vec![0i64];
        while let Some((path, depth, is_done)) = waiting.pop() {
            env.check()?;
            if is_done {
                let sum = sums.pop().unwrap_or(0);
                if let Some(above) = sums.last_mut() {
                    *above += sum;
                }
                if depth <= most {
                    env.print(format!("{}\t{path}\n", show(sum)))?;
                }
                continue;
            }
            let stat = match env.lstat(&path) {
                Ok(stat) => stat,
                Err(e) => {
                    code = env.fail(1, format!("du: {path}: {}", e.message()))?;
                    continue;
                }
            };
            if stat.is_dir() {
                sums.push(stat.blocks);
                waiting.push((path.clone(), depth, true));
                let mut names = env.names_in(&path);
                names.sort();
                waiting.extend(names.into_iter().rev().map(|n| (format!("{path}/{n}"), depth + 1, false)));
                continue;
            }
            if let Some(sum) = sums.last_mut() {
                *sum += stat.blocks;
            }
            if options.has('a') || depth == 0 {
                env.print(format!("{}\t{path}\n", show(stat.blocks)))?;
            }
        }
        total += sums.first().copied().unwrap_or(0);
    }
    if options.has('c') {
        env.print(format!("{}\ttotal\n", show(total)))?;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_modes_and_sizes() {
        assert_eq!(mode_text(0o100_644), "-rw-r--r--");
        assert_eq!([mode_text(0o041_777), mode_text(0o104_711)], ["drwxrwxrwt", "-rws--x--x"]);
        assert_eq!([human(0), human(1536), human(20_480), human(5 << 30)], ["0", "1.5K", "20K", "5.0G"]);
        assert_eq!([user_name(10_100), user_name(2000)], ["u0_a100", "shell"]);
    }
}
