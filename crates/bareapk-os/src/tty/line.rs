//! The work of a terminal on what goes through it: lines that can be changed while somebody types them, what comes back to the
//! screen, and the characters that are signals.

use std::collections::VecDeque;

use super::settings::*;
use crate::pipe::take_front;

pub(super) const SIGINT: i32 = 2;
pub(super) const SIGQUIT: i32 = 3;
pub(super) const SIGTSTP: i32 = 20;

/// The longest line, as on Linux. What is typed after it is lost, but its end is not.
const LONGEST: usize = 4095;
/// Bytes that wait for a reader, in each direction, before the writer waits.
const ROOM: usize = 64 << 10;

#[derive(Default)]
pub(super) struct Line {
    settings: Settings,
    /// What the program can read.
    input: VecDeque<u8>,
    /// The lengths of the lines in `input`, when it comes in lines. An empty one is the end of the input.
    ends: VecDeque<usize>,
    /// The line that is being typed.
    edit: Vec<u8>,
    /// The next character has no meaning of its own.
    is_literal: bool,
    /// What the screen has not got yet.
    output: VecDeque<u8>,
    /// Control and S: the program waits with its output.
    is_stopped: bool,
}

/// How many bytes show a character as the echo writes it.
fn width(byte: u8) -> usize {
    if byte < 32 || byte == 127 { 2 } else { 1 }
}

impl Line {
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn set(&mut self, new: Settings) {
        let was_lines = self.settings.has(ICANON);
        self.settings = new;
        if was_lines && !new.has(ICANON) {
            self.input.extend(self.edit.drain(..));
            self.ends.clear();
        } else if !was_lines && new.has(ICANON) && !self.input.is_empty() {
            self.ends.push_back(self.input.len());
        }
        if new.input & IXON == 0 {
            self.is_stopped = false;
        }
    }

    /// Takes typed bytes. Gives how many, and the signals that are among them.
    pub fn typed(&mut self, bytes: &[u8]) -> (usize, Vec<i32>) {
        let mut signals = Vec::new();
        let taken = bytes.len().min(ROOM.saturating_sub(self.input.len()));
        bytes[..taken].iter().for_each(|byte| self.take(*byte, &mut signals));
        (taken, signals)
    }

    pub fn has_room_for_typing(&self) -> bool {
        self.input.len() < ROOM
    }

    fn take(&mut self, mut byte: u8, signals: &mut Vec<i32>) {
        let s = self.settings;
        if s.input & ISTRIP != 0 {
            byte &= 0x7f;
        }
        if std::mem::take(&mut self.is_literal) {
            return self.add(byte);
        }
        if s.input & IXON != 0 {
            if s.is(VSTART, byte) || self.is_stopped && s.input & IXANY != 0 {
                self.is_stopped = false;
                if s.is(VSTART, byte) {
                    return;
                }
            } else if s.is(VSTOP, byte) {
                self.is_stopped = true;
                return;
            }
        }
        match byte {
            b'\r' if s.input & IGNCR != 0 => return,
            b'\r' if s.input & ICRNL != 0 => byte = b'\n',
            b'\n' if s.input & INLCR != 0 => byte = b'\r',
            _ => {}
        }
        if s.has(ISIG) {
            let found = [(VINTR, SIGINT), (VQUIT, SIGQUIT), (VSUSP, SIGTSTP)];
            if let Some((_, signal)) = found.into_iter().find(|(at, _)| s.is(*at, byte)) {
                if !s.has(NOFLSH) {
                    self.forget_input();
                    self.forget_output();
                }
                self.is_stopped = false;
                self.echo(byte);
                signals.push(signal);
                return;
            }
        }
        if !s.has(ICANON) {
            self.echo(byte);
            self.input.push_back(byte);
            return;
        }
        let extended = s.has(IEXTEN);
        if s.is(VERASE, byte) {
            self.erase();
        } else if s.is(VKILL, byte) {
            self.kill();
        } else if extended && s.is(VWERASE, byte) {
            self.erase_word();
        } else if extended && s.is(VLNEXT, byte) {
            self.is_literal = true;
            if s.has(ECHO) && s.has(ECHOCTL) {
                self.output.extend(b"^\x08");
            }
        } else if extended && s.is(VREPRINT, byte) {
            self.echo(byte);
            self.print(b"\n");
            let line = self.edit.clone();
            line.iter().for_each(|byte| self.echo(*byte));
        } else if s.is(VEOF, byte) {
            self.finish();
        } else if byte == b'\n' || s.is(VEOL, byte) || s.is(VEOL2, byte) {
            if s.has(ECHO) || s.has(ECHONL) && byte == b'\n' {
                self.print(&[byte]);
            }
            self.edit.push(byte);
            self.finish();
        } else {
            self.add(byte);
        }
    }

    /// A character without a meaning for the terminal.
    fn add(&mut self, byte: u8) {
        if !self.settings.has(ICANON) {
            self.echo(byte);
            self.input.push_back(byte);
        } else if self.edit.len() < LONGEST {
            self.echo(byte);
            self.edit.push(byte);
        }
    }

    fn finish(&mut self) {
        self.ends.push_back(self.edit.len());
        self.input.extend(self.edit.drain(..));
    }

    fn echo(&mut self, byte: u8) {
        if !self.settings.has(ECHO) {
            return;
        }
        if width(byte) == 2 && self.settings.has(ECHOCTL) && !matches!(byte, b'\t' | b'\n') {
            self.output.extend([b'^', byte ^ 0x40]);
        } else {
            self.print(&[byte]);
        }
    }

    /// Removes the last character, which can have several bytes.
    fn erase(&mut self) {
        let Some(mut byte) = self.edit.pop() else { return };
        while self.settings.input & IUTF8 != 0 && byte & 0xc0 == 0x80 {
            let Some(before) = self.edit.pop() else { break };
            byte = before;
        }
        if self.settings.has(ECHO) && self.settings.has(ECHOE) {
            for _ in 0..width(byte) {
                self.output.extend(b"\x08 \x08");
            }
        }
    }

    fn erase_word(&mut self) {
        while self.edit.last().is_some_and(|b| b.is_ascii_whitespace()) {
            self.erase();
        }
        while self.edit.last().is_some_and(|b| !b.is_ascii_whitespace()) {
            self.erase();
        }
    }

    fn kill(&mut self) {
        if self.settings.has(ECHOKE) {
            while !self.edit.is_empty() {
                self.erase();
            }
        } else if self.settings.has(ECHO) && self.settings.has(ECHOK) {
            self.print(b"\n");
        }
        self.edit.clear();
    }

    /// Takes what a program writes. Gives how many bytes.
    pub fn printed(&mut self, bytes: &[u8]) -> usize {
        if self.is_stopped {
            return 0;
        }
        let taken = bytes.len().min(ROOM.saturating_sub(self.output.len()));
        self.print(&bytes[..taken]);
        taken
    }

    pub fn has_room_for_printing(&self) -> bool {
        !self.is_stopped && self.output.len() < ROOM
    }

    fn print(&mut self, bytes: &[u8]) {
        let how = self.settings.output;
        if how & OPOST == 0 {
            self.output.extend(bytes);
            return;
        }
        for byte in bytes {
            match byte {
                b'\n' if how & ONLCR != 0 => self.output.extend(b"\r\n"),
                b'\r' if how & OCRNL != 0 => self.output.push_back(b'\n'),
                other => self.output.push_back(*other),
            }
        }
    }

    /// The bytes that a program can read at once. For `poll`, `least` is what it waits for.
    pub fn is_readable(&self, least: usize) -> bool {
        if self.settings.has(ICANON) { !self.ends.is_empty() } else { self.input.len() >= least.max(1) }
    }

    /// Bytes for `FIONREAD`.
    pub fn waiting(&self) -> usize {
        self.input.len()
    }

    /// Gives a program what there is, at most one line when input comes in lines.
    pub fn read(&mut self, buffer: &mut [u8]) -> usize {
        if !self.settings.has(ICANON) {
            return take_front(&mut self.input, buffer);
        }
        let Some(left) = self.ends.front_mut() else { return 0 };
        let count = (*left).min(buffer.len());
        *left -= count;
        if *left == 0 {
            self.ends.pop_front();
        }
        take_front(&mut self.input, &mut buffer[..count])
    }

    /// Gives the screen what there is.
    pub fn show(&mut self, buffer: &mut [u8]) -> usize {
        take_front(&mut self.output, buffer)
    }

    pub fn shown_later(&self) -> usize {
        self.output.len()
    }

    pub fn forget_input(&mut self) {
        self.input.clear();
        self.ends.clear();
        self.edit.clear();
    }

    pub fn forget_output(&mut self) {
        self.output.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &mut Line) -> String {
        let mut buffer = [0; 256];
        let count = line.read(&mut buffer);
        String::from_utf8_lossy(&buffer[..count]).into_owned()
    }

    fn screen(line: &mut Line) -> String {
        let mut buffer = [0; 256];
        let count = line.show(&mut buffer);
        String::from_utf8_lossy(&buffer[..count]).into_owned()
    }

    #[test]
    fn a_line_can_be_changed_until_its_end() {
        let mut line = Line::default();
        line.typed(b"lx\x7fs -a");
        assert!(!line.is_readable(1));
        line.typed(b" foo bar\x17baz\r");
        assert_eq!(read(&mut line), "ls -a foo baz\n");
        assert_eq!(screen(&mut line), "lx\x08 \x08s -a foo bar\x08 \x08\x08 \x08\x08 \x08baz\r\n");
        // A whole line goes, and a character of two bytes is one.
        line.set(Settings { input: line.settings().input | IUTF8, ..*line.settings() });
        line.typed("gone\x15ö\x7fa\n".as_bytes());
        assert_eq!(read(&mut line), "a\n");
    }

    #[test]
    fn lines_come_one_by_one() {
        let mut line = Line::default();
        line.typed(b"one\ntwo\nthree\x04\x04");
        let mut part = [0; 2];
        assert_eq!((line.read(&mut part), &part), (2, b"on"));
        assert_eq!([read(&mut line), read(&mut line), read(&mut line)], ["e\n", "two\n", "three"]);
        // Control and D without a line before it is the end.
        assert!(line.is_readable(1));
        assert_eq!((read(&mut line), line.is_readable(1)), (String::new(), false));
    }

    #[test]
    fn some_characters_are_signals() {
        let mut line = Line::default();
        assert_eq!(line.typed(b"abc\x03d\x1c\x1a"), (7, vec![SIGINT, SIGQUIT, SIGTSTP]));
        assert_eq!(screen(&mut line), "^Z");
        line.typed(b"\x16\x03\n");
        assert_eq!(read(&mut line), "\x03\n");
    }

    #[test]
    fn a_program_can_get_each_key() {
        let mut line = Line::default();
        line.typed(b"ab");
        let raw = Settings { input: 0, local: 0, output: 0, ..*line.settings() };
        line.set(raw);
        assert_eq!(line.typed(b"\x03\r\x1b[A"), (5, vec![]));
        assert!(line.is_readable(7) && !line.is_readable(8));
        assert_eq!(read(&mut line), "ab\x03\r\x1b[A");
        line.printed(b"x\ny");
        assert_eq!(screen(&mut line), "abx\ny");
    }

    #[test]
    fn output_waits_for_its_reader() {
        let mut line = Line::default();
        line.typed(b"\x13");
        assert_eq!((line.printed(b"late"), line.has_room_for_printing()), (0, false));
        line.typed(b"\x11");
        assert_eq!(line.printed(&vec![b'x'; ROOM + 5]), ROOM);
        assert!(!line.has_room_for_printing());
        assert_eq!(line.typed(&vec![b'\n'; ROOM + 5]).0, ROOM);
        assert!(!line.has_room_for_typing());
    }

    #[test]
    fn settings_keep_their_form() {
        let mut data = [0; SIZE_WITH_SPEEDS];
        let settings = Settings::default();
        settings.write(&mut data).unwrap();
        assert_eq!(data[..4], [0, 5, 0, 0]);
        let mut read = Settings { input: 7, ..settings };
        read.read(&data).unwrap();
        assert_eq!(read, settings);
        assert!(read.read(&data[..20]).is_none());
    }
}
