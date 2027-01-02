//! `stty` and `tty`: the settings and the name of the terminal that a command has.

use bareapk_os::abi::{TCGETS, TCSETSW, TIOCSWINSZ};

use crate::io::Done;
use crate::run::Env;
use crate::tty::{Settings, Tty};

/// A word, the byte in `struct termios` and the bits there. The first four bytes are for what is typed, the next for what is
/// written, and those from 12 on for the work on lines.
const FLAGS: [(&str, usize, u8); 16] = [
    ("inlcr", 0, 0o100),
    ("igncr", 0, 0o200),
    ("icrnl", 1, 1),
    ("ixon", 1, 4),
    ("iutf8", 1, 0o100),
    ("opost", 4, 1),
    ("onlcr", 4, 4),
    ("isig", 12, 1),
    ("icanon", 12, 2),
    ("echo", 12, 0o10),
    ("echoe", 12, 0o20),
    ("echok", 12, 0o40),
    ("echonl", 12, 0o100),
    ("noflsh", 12, 0o200),
    ("echoctl", 13, 2),
    ("iexten", 13, 0o200),
];
/// What `raw` turns off and `cooked` turns on.
const LINES: [&str; 7] = ["icrnl", "ixon", "opost", "isig", "icanon", "iexten", "echo"];
const VTIME: usize = 17 + 5;
const VMIN: usize = 17 + 6;

fn set(settings: &mut Settings, word: &str, on: bool) -> bool {
    let Some((_, at, bits)) = FLAGS.iter().find(|(name, ..)| *name == word) else { return false };
    if on {
        settings[*at] |= bits
    } else {
        settings[*at] &= !bits
    }
    true
}

pub(super) fn tty(env: &mut Env, arguments: &[String]) -> Done {
    let found = env.io.input.terminal();
    let quiet = arguments.iter().any(|a| a == "-s");
    match found {
        Some(tty) if !quiet => env.print(tty.name() + "\n").map(|()| 0),
        Some(_) => Ok(0),
        None if quiet => Ok(1),
        None => env.print("not a tty\n").map(|()| 1),
    }
}

fn show(env: &Env, tty: &Tty, settings: &Settings) -> Done {
    let size = tty.size();
    let flags = FLAGS.map(|(name, at, bits)| {
        let sign = if settings[at] & bits == 0 { "-" } else { "" };
        format!("{sign}{name}")
    });
    env.print(format!(
        "speed 38400 baud; rows {}; columns {};\nmin = {}; time = {};\n{}\n",
        size.rows,
        size.columns,
        settings[VMIN],
        settings[VTIME],
        flags.join(" ")
    ))?;
    Ok(0)
}

pub(super) fn stty(env: &mut Env, arguments: &[String]) -> Done {
    let Some(tty) = env.io.input.terminal() else {
        return env.fail(1, "stty: standard input: Not a typewriter");
    };
    let mut settings = [0; 36];
    if let Err(e) = tty.ask(TCGETS, &mut settings) {
        return env.fail(1, format!("stty: {}", e.message()));
    }
    if arguments.is_empty() || arguments == ["-a"] {
        return show(env, &tty, &settings);
    }
    let mut size = tty.size();
    let mut words = arguments.iter().map(String::as_str);
    while let Some(word) = words.next() {
        let mut number = || words.next().and_then(|n| n.parse::<u16>().ok());
        let known = match word {
            "size" => {
                env.print(format!("{} {}\n", size.rows, size.columns))?;
                true
            }
            "raw" | "-cooked" => LINES.iter().all(|name| *name == "echo" || set(&mut settings, name, false)),
            "cooked" | "-raw" => LINES.iter().all(|name| *name == "echo" || set(&mut settings, name, true)),
            "sane" => {
                LINES.iter().for_each(|name| _ = set(&mut settings, name, true));
                ["onlcr", "echoe", "echok", "echoctl"].iter().all(|name| set(&mut settings, name, true))
            }
            "rows" => number().map(|n| size.rows = n).is_some(),
            "cols" | "columns" => number().map(|n| size.columns = n).is_some(),
            "min" => number().map(|n| settings[VMIN] = n.min(255) as u8).is_some(),
            "time" => number().map(|n| settings[VTIME] = n.min(255) as u8).is_some(),
            other => set(&mut settings, other.trim_start_matches('-'), !other.starts_with('-')),
        };
        if !known {
            return env.fail(1, format!("stty: unknown or incomplete `{word}`"));
        }
    }
    let mut window = [0; 8];
    window[..2].copy_from_slice(&size.rows.to_le_bytes());
    window[2..4].copy_from_slice(&size.columns.to_le_bytes());
    let changed = tty.ask(TCSETSW, &mut settings).and_then(|()| {
        // A terminal without a size keeps none.
        if size == tty.size() { Ok(()) } else { tty.ask(TIOCSWINSZ, &mut window) }
    });
    changed.map_or_else(|e| env.fail(1, format!("stty: {}", e.message())), |()| Ok(0))
}
