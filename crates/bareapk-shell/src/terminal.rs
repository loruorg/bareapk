//! A shell for a person: shows what is typed, lets it be changed, and keeps the last lines.

use crate::Size;
use crate::io::{Input, Output, Stop};
use crate::run::{Env, INTERRUPTED};
use crate::tty::Tty;

/// Where the person is.
pub(crate) enum Screen {
    /// At another computer, whose terminal passes on each key and shows each byte as it is.
    Far(Size),
    /// In a terminal of the device.
    Own(Tty),
}

impl Screen {
    fn size(&self) -> Size {
        match self {
            Screen::Far(size) => *size,
            Screen::Own(tty) => tty.size(),
        }
    }
}

/// Puts a return before each new line, as a terminal in raw mode needs.
struct Raw(Output);

impl std::io::Write for Raw {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut out = Vec::with_capacity(data.len() + 16);
        for byte in data {
            if *byte == b'\n' {
                out.push(b'\r');
            }
            out.push(*byte);
        }
        self.0.write(&out).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Editor {
    input: Input,
    screen: Screen,
    output: Output,
    line: Vec<char>,
    /// Place of the cursor in the line.
    at: usize,
    prompt: String,
    /// Older lines, the last one newest.
    known: Vec<String>,
    /// Which one of them is shown.
    shown: usize,
    /// The first letter on the screen, when the line has no room there.
    from: usize,
}

/// Draws a line with its prompt in one row, whatever its length is: a long line moves to the side with the cursor at `at`, and a mark
/// at the end of the row says where there is more. `from` is the first letter on the screen.
fn row(prompt: &str, line: &[char], at: usize, from: &mut usize, columns: usize) -> String {
    /// Less room than this is none.
    const LEAST: usize = 8;
    let prompt: Vec<char> = prompt.chars().collect();
    // The last column stays free, because a letter there can begin a new row.
    if prompt.len() + line.len() < columns || columns < 2 * LEAST {
        *from = 0;
        let back = line.len() - at;
        let back = if back > 0 { format!("\x1b[{back}D") } else { String::new() };
        return format!(
            "\r{}{}\x1b[K{back}",
            prompt.iter().collect::<String>(),
            line.iter().collect::<String>()
        );
    }
    // A long prompt keeps its end.
    let prompt = &prompt[prompt.len().saturating_sub(columns - LEAST - 2)..];
    let room = columns - prompt.len() - 2;
    if at < *from || at > *from + room || *from > line.len() {
        *from = at.saturating_sub(room / 2);
    }
    let shown = &line[*from..line.len().min(*from + room)];
    let mark = match (*from > 0, line.len() > *from + room) {
        (true, true) => '*',
        (true, false) => '<',
        (false, true) => '>',
        (false, false) => ' ',
    };
    let (prompt, text): (String, String) = (prompt.iter().collect(), shown.iter().collect());
    let gap = " ".repeat(room - shown.len());
    let column = prompt.chars().count() + at - *from;
    let right = if column > 0 { format!("\x1b[{column}C") } else { String::new() };
    format!("\r{prompt}{text}{gap}{mark}\x1b[K\r{right}")
}

enum Typed {
    Line(String),
    /// Control and C.
    Dropped,
    /// Control and D in an empty line, or the end of the input.
    Over,
}

impl Editor {
    fn byte(&self) -> Option<u8> {
        if let Screen::Own(tty) = &self.screen {
            return tty.byte();
        }
        let mut byte = [0];
        matches!(self.input.read(&mut byte), Ok(1)).then_some(byte[0])
    }

    fn show(&mut self) -> Result<(), Stop> {
        let columns = self.screen.size().columns.into();
        let row = row(&self.prompt, &self.line, self.at, &mut self.from, columns);
        self.output.write(row.as_bytes())
    }

    fn take_known(&mut self, step: isize) {
        let next = self.shown.saturating_add_signed(step).min(self.known.len());
        self.shown = next;
        self.line = self.known.get(next).map(|l| l.chars().collect()).unwrap_or_default();
        self.at = self.line.len();
    }

    /// A key that comes as several bytes: arrows, start, end, delete.
    fn key(&mut self) -> Option<()> {
        let kind = self.byte()?;
        if kind != b'[' && kind != b'O' {
            return Some(());
        }
        let mut code = self.byte()?;
        let mut number = 0;
        while code.is_ascii_digit() || code == b';' {
            number = if code == b';' { 0 } else { number * 10 + u32::from(code - b'0') };
            code = self.byte()?;
        }
        match (code, number) {
            (b'A', _) => self.take_known(-1),
            (b'B', _) => self.take_known(1),
            (b'C', _) => self.at = (self.at + 1).min(self.line.len()),
            (b'D', _) => self.at = self.at.saturating_sub(1),
            (b'H', _) | (b'~', 1 | 7) => self.at = 0,
            (b'F', _) | (b'~', 4 | 8) => self.at = self.line.len(),
            (b'~', 3) if self.at < self.line.len() => drop(self.line.remove(self.at)),
            _ => {}
        }
        Some(())
    }

    fn read(&mut self) -> Result<Typed, Stop> {
        if let Screen::Own(tty) = &self.screen {
            tty.edit();
        }
        let typed = self.read_line();
        if let Screen::Own(tty) = &self.screen {
            tty.leave();
        }
        typed
    }

    fn read_line(&mut self) -> Result<Typed, Stop> {
        (self.line, self.at, self.shown, self.from) = (Vec::new(), 0, self.known.len(), 0);
        self.show()?;
        loop {
            let Some(byte) = self.byte() else { return Ok(Typed::Over) };
            match byte {
                b'\r' | b'\n' => {
                    self.output.write(b"\r\n")?;
                    return Ok(Typed::Line(self.line.iter().collect()));
                }
                3 => {
                    self.output.write(b"^C\r\n")?;
                    return Ok(Typed::Dropped);
                }
                4 if self.line.is_empty() => return Ok(Typed::Over),
                4 if self.at < self.line.len() => drop(self.line.remove(self.at)),
                8 | 127 if self.at > 0 => {
                    self.at -= 1;
                    self.line.remove(self.at);
                }
                1 => self.at = 0,
                5 => self.at = self.line.len(),
                11 => self.line.truncate(self.at),
                21 => {
                    self.line.drain(..self.at);
                    self.at = 0;
                }
                12 => self.output.write(b"\x1b[H\x1b[2J")?,
                27 => {
                    if self.key().is_none() {
                        return Ok(Typed::Over);
                    }
                }
                32.. if byte != 127 => {
                    // The other bytes of a letter follow at once.
                    let more = match byte {
                        0xf0.. => 3,
                        0xe0.. => 2,
                        0xc0.. => 1,
                        _ => 0,
                    };
                    let letter: Vec<u8> =
                        std::iter::once(byte).chain((0..more).map_while(|_| self.byte())).collect();
                    for letter in String::from_utf8_lossy(&letter).chars() {
                        self.line.insert(self.at, letter);
                        self.at += 1;
                    }
                }
                _ => {}
            }
            self.show()?;
        }
    }
}

fn prompt(env: &Env) -> String {
    let device = env.os().property("ro.product.device").unwrap_or_else(|| "bareapk".into());
    let sign = if env.user.uid == 0 { '#' } else { '$' };
    let failed = if env.status == 0 { String::new() } else { format!("{}|", env.status) };
    format!("{failed}{device}:{} {sign} ", env.folder)
}

/// What `ENV` names is run first, as `mksh` does it. Apps with a terminal prepare their shell with that.
fn prepare(env: &mut Env) -> Result<(), Stop> {
    let Some(file) = env.get("ENV").filter(|file| !file.is_empty()) else { return Ok(()) };
    let Ok(Ok(text)) = env.open(&file).map(|input| input.all()) else { return Ok(()) };
    env.status = env.run_text(&String::from_utf8_lossy(&text))?;
    Ok(())
}

fn measure(env: &mut Env, screen: &Screen) {
    let size = screen.size();
    env.export("COLUMNS", &size.columns.to_string());
    env.export("LINES", &size.rows.to_string());
}

pub(crate) fn interact(env: &mut Env, screen: Screen) -> i32 {
    measure(env, &screen);
    let output = env.io.output.clone();
    if matches!(screen, Screen::Far(_)) {
        // A terminal of the device does this itself.
        env.io.output = Output::new(Box::new(Raw(output.clone())));
        env.io.error = Output::new(Box::new(Raw(env.io.error.clone())));
    }
    let mut editor = Editor {
        input: env.io.input.clone(),
        screen,
        output,
        line: Vec::new(),
        at: 0,
        prompt: String::new(),
        known: Vec::new(),
        shown: 0,
        from: 0,
    };
    if matches!(editor.screen, Screen::Own(_))
        && let Err(stop) = prepare(env)
    {
        return crate::start::code(Err(stop));
    }
    let shell = env.stopped.clone();
    loop {
        editor.prompt = prompt(env);
        let typed = editor.read();
        // The screen can have another size since the last line.
        measure(env, &editor.screen);
        let mut text = match typed {
            Ok(Typed::Line(line)) => line,
            Ok(Typed::Dropped) => {
                env.status = INTERRUPTED;
                continue;
            }
            Ok(Typed::Over) | Err(_) => return env.status,
        };
        // A command that is not complete goes on in the next line.
        while crate::parse::is_open(&(text.clone() + "\n")) {
            editor.prompt = "> ".into();
            match editor.read() {
                Ok(Typed::Line(more)) => text = format!("{text}\n{more}"),
                Ok(Typed::Dropped) => text.clear(),
                Ok(Typed::Over) | Err(_) => return env.status,
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        editor.known.push(text.clone());
        env.stopped = shell.begin_line();
        match env.run_text(&text) {
            // Control and C. A command that waited for its input has ended as if there was no more of it.
            Ok(_) | Err(Stop::Closed) if env.stopped.is_stopped() && !shell.is_stopped() => {
                env.status = INTERRUPTED;
                // The terminal has shown the key in the row of the command.
                if matches!(editor.screen, Screen::Own(_)) && editor.output.write(b"\n").is_err() {
                    return env.status;
                }
            }
            Ok(code) => {
                env.status = code;
                if let Screen::Own(tty) = &mut editor.screen
                    && code == 0
                {
                    tty.keep();
                }
            }
            Err(Stop::Exit(code)) => return code,
            // Nobody reads any more.
            Err(Stop::Closed) => return 141,
            Err(_) => env.status = 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn a_long_line_stays_in_one_row() {
        let mut from = 0;
        assert_eq!(row("$ ", &letters("ls -a"), 5, &mut from, 20), "\r$ ls -a\x1b[K");
        assert_eq!(row("$ ", &letters("ls -a"), 2, &mut from, 20), "\r$ ls -a\x1b[K\x1b[3D");
        // 16 letters have room. The view moves when the cursor leaves it, and not before.
        let long = letters("echo 0123456789abcdef");
        assert_eq!(row("$ ", &long, 21, &mut from, 20), "\r$ 89abcdef        <\x1b[K\r\x1b[10C");
        assert_eq!(
            (row("$ ", &long, 14, &mut from, 20), from),
            ("\r$ 89abcdef        <\x1b[K\r\x1b[3C".into(), 13)
        );
        assert_eq!(row("$ ", &long, 0, &mut from, 20), "\r$ echo 0123456789a>\x1b[K\r\x1b[2C");
        // Of a long prompt the end is there, and every row has the same length.
        for at in 0..=long.len() {
            let row = row("bareapk:/data/user/0/app $ ", &long, at, &mut from, 24);
            let text = row.trim_start_matches('\r').split('\x1b').next().unwrap();
            assert_eq!(text.chars().count(), 23, "{row:?}");
            assert!(text.contains("app $ "), "{row:?}");
        }
    }
}
