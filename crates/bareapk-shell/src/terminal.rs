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

    fn show(&self) -> Result<(), Stop> {
        let line: String = self.line.iter().collect();
        let mut out = format!("\r{}{line}\x1b[K", self.prompt);
        let back = self.line.len() - self.at;
        if back > 0 {
            out += &format!("\x1b[{back}D");
        }
        self.output.write(out.as_bytes())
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
        (self.line, self.at, self.shown) = (Vec::new(), 0, self.known.len());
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
    let size = match screen {
        Screen::Far(size) => *size,
        Screen::Own(tty) => tty.size(),
    };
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
