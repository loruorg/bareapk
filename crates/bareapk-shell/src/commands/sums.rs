//! Checksums and other forms of bytes.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::each_input;
use crate::io::{Done, Input};
use crate::options::Options;
use crate::run::Env;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Feeds an input to a function in pieces.
fn feed(input: &Input, mut each: impl FnMut(&[u8])) {
    let mut buffer = vec![0; 64 << 10];
    while let Ok(count) = input.read(&mut buffer)
        && count > 0
    {
        each(&buffer[..count]);
    }
}

fn sum<D: sha2::digest::Digest>(env: &mut Env, command: &str, arguments: &[String]) -> Done {
    let options = Options::read(env, command, arguments, "bcs", &[("brief", 'b')])?;
    each_input(env, command, &options.rest, |name, input| {
        let mut digest = D::new();
        feed(&input, |piece| sha2::digest::Digest::update(&mut digest, piece));
        let sum = hex(&digest.finalize());
        env.print(if options.has('b') { format!("{sum}\n") } else { format!("{sum}  {name}\n") })
    })
}

pub(super) fn md5(env: &mut Env, arguments: &[String]) -> Done {
    sum::<md5::Md5>(env, "md5sum", arguments)
}

pub(super) fn sha1(env: &mut Env, arguments: &[String]) -> Done {
    sum::<sha1::Sha1>(env, "sha1sum", arguments)
}

pub(super) fn sha256(env: &mut Env, arguments: &[String]) -> Done {
    sum::<sha2::Sha256>(env, "sha256sum", arguments)
}

pub(super) fn sha512(env: &mut Env, arguments: &[String]) -> Done {
    sum::<sha2::Sha512>(env, "sha512sum", arguments)
}

/// The sum of POSIX, which has the length behind the data and other bits first than that of ZIP files.
pub(super) fn cksum(env: &mut Env, arguments: &[String]) -> Done {
    each_input(env, "cksum", arguments, |name, input| {
        let (mut sum, mut length) = (0u32, 0u64);
        let step = |mut sum: u32, byte: u8| {
            sum ^= u32::from(byte) << 24;
            for _ in 0..8 {
                sum = if sum >> 31 == 1 { sum << 1 ^ 0x04c1_1db7 } else { sum << 1 };
            }
            sum
        };
        feed(&input, |piece| {
            length += piece.len() as u64;
            sum = piece.iter().fold(sum, |sum, byte| step(sum, *byte));
        });
        let mut rest = length;
        while rest > 0 {
            sum = step(sum, rest as u8);
            rest >>= 8;
        }
        let name = if name == "-" { String::new() } else { format!(" {name}") };
        env.print(format!("{} {length}{name}\n", !sum))
    })
}

pub(super) fn base64(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "base64", arguments, "diw:", &[("decode", 'd'), ("wrap", 'w')])?;
    let width = options.number(env, "base64", 'w', 76)?.max(0) as usize;
    let mut bad = false;
    let code = each_input(env, "base64", &options.rest, |_, input| {
        let data = input.all().unwrap_or_default();
        if options.has('d') {
            let clean: Vec<u8> = data.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
            return match STANDARD.decode(&clean) {
                Ok(bytes) => env.print(bytes),
                Err(_) => {
                    bad = true;
                    Ok(())
                }
            };
        }
        let text = STANDARD.encode(data);
        if width == 0 {
            return env.print(text);
        }
        let lines = text.as_bytes().chunks(width).map(String::from_utf8_lossy);
        env.print(lines.map(|l| l.into_owned() + "\n").collect::<String>())
    })?;
    if bad { env.fail(1, "base64: bad input") } else { Ok(code) }
}

pub(super) fn xxd(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "xxd", arguments, "c:g:l:o:prs:", &[])?;
    if options.has('r') {
        return each_input(env, "xxd", &options.rest, |_, input| {
            let text = String::from_utf8_lossy(&input.all().unwrap_or_default()).into_owned();
            let mut out = Vec::new();
            for line in text.lines() {
                // A line can have its place in front and letters behind.
                let line = line
                    .split_once(": ")
                    .map_or(line, |(_, rest)| rest)
                    .split("  ")
                    .next()
                    .unwrap_or_default();
                let digits: Vec<u8> = line.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
                out.extend(digits.as_chunks::<2>().0.iter().map(|d| d[0] << 4 | d[1]));
            }
            env.print(out)
        });
    }
    let plain = options.has('p');
    let columns = options.number(env, "xxd", 'c', if plain { 30 } else { 16 })?.clamp(1, 256) as usize;
    let group = options.number(env, "xxd", 'g', 2)?.clamp(0, 256) as usize;
    let group = if group == 0 { columns } else { group };
    let skip = options.number(env, "xxd", 's', 0)?.max(0) as usize;
    let most = options.number(env, "xxd", 'l', i64::MAX)?.max(0) as usize;
    each_input(env, "xxd", &options.rest, |_, input| {
        let data = input.all().unwrap_or_default();
        let data = data.get(skip..).unwrap_or_default();
        let data = &data[..data.len().min(most)];
        let mut out = String::new();
        for (i, row) in data.chunks(columns).enumerate() {
            if plain {
                out += &(hex(row) + "\n");
                continue;
            }
            let bytes: Vec<String> = row.chunks(group).map(hex).collect();
            let width = columns * 2 + columns.div_ceil(group) - 1;
            let letters: String =
                row.iter().map(|b| if (32..127).contains(b) { char::from(*b) } else { '.' }).collect();
            out += &format!("{:08x}: {:<width$}  {letters}\n", skip + i * columns, bytes.join(" "));
        }
        env.print(out)
    })
}

pub(super) fn od(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "od", arguments, "A:j:N:t:vbcdosx", &[])?;
    let kind = match options.value('t') {
        Some(kind) => kind.to_owned(),
        None if options.has('c') => "c".into(),
        None if options.has('b') => "o1".into(),
        None if options.has('x') => "x2".into(),
        None if options.has('d') => "u2".into(),
        None => "o2".into(),
    };
    let size = kind.get(1..).and_then(|size| size.parse().ok());
    let size: usize = size.unwrap_or(if kind.starts_with('c') { 1 } else { 4 });
    if ![1, 2, 4, 8].contains(&size) || kind.is_empty() || !kind.is_ascii() {
        return env.fail(1, format!("od: bad -t {kind}"));
    }
    let base = options.value('A').and_then(|a| a.chars().next()).unwrap_or('o');
    let place = |at: usize| match base {
        'n' => String::new(),
        'x' => format!("{at:06x}"),
        'd' => format!("{at:07}"),
        _ => format!("{at:07o}"),
    };
    let skip = options.number(env, "od", 'j', 0)?.max(0) as usize;
    let most = options.number(env, "od", 'N', i64::MAX)?.max(0) as usize;
    each_input(env, "od", &options.rest, |_, input| {
        let data = input.all().unwrap_or_default();
        let data = data.get(skip..).unwrap_or_default();
        let data = &data[..data.len().min(most)];
        let mut out = String::new();
        for (i, row) in data.chunks(16).enumerate() {
            out += &place(skip + i * 16);
            for piece in row.chunks(size) {
                let mut bytes = [0; 8];
                bytes[..piece.len()].copy_from_slice(piece);
                let n = u64::from_le_bytes(bytes);
                let signed = (n << (64 - size * 8)) as i64 >> (64 - size * 8);
                out += &match kind.as_bytes()[0] {
                    b'x' => format!(" {n:0width$x}", width = size * 2),
                    b'o' => format!(" {n:0width$o}", width = (size * 8).div_ceil(3)),
                    b'u' => format!(" {n:>width$}", width = [3, 5, 10, 20][size.ilog2() as usize]),
                    b'c' | b'a' => match piece[0] {
                        b'\n' => "  \\n".into(),
                        b'\t' => "  \\t".into(),
                        b'\r' => "  \\r".into(),
                        0 => "  \\0".into(),
                        b @ 32..127 => format!("   {}", char::from(b)),
                        b => format!(" {b:03o}"),
                    },
                    _ => format!(" {signed:>width$}", width = [4, 6, 11, 20][size.ilog2() as usize]),
                };
            }
            out.push('\n');
        }
        let end = place(skip + data.len());
        env.print(if end.is_empty() { out } else { format!("{out}{end}\n") })
    })
}
