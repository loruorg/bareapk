//! What a program sets for a terminal: `struct termios`.

/// The special characters by their place in `c_cc`.
pub(super) const VINTR: usize = 0;
pub(super) const VQUIT: usize = 1;
pub(super) const VERASE: usize = 2;
pub(super) const VKILL: usize = 3;
pub(super) const VEOF: usize = 4;
pub(super) const VTIME: usize = 5;
pub(super) const VMIN: usize = 6;
pub(super) const VSTART: usize = 8;
pub(super) const VSTOP: usize = 9;
pub(super) const VSUSP: usize = 10;
pub(super) const VEOL: usize = 11;
pub(super) const VREPRINT: usize = 12;
pub(super) const VWERASE: usize = 14;
pub(super) const VLNEXT: usize = 15;
pub(super) const VEOL2: usize = 16;

/// Flags for what is typed.
pub(super) const ISTRIP: u32 = 0o40;
pub(super) const INLCR: u32 = 0o100;
pub(super) const IGNCR: u32 = 0o200;
pub(super) const ICRNL: u32 = 0o400;
pub(super) const IXON: u32 = 0o2000;
pub(super) const IXANY: u32 = 0o4000;
pub(super) const IUTF8: u32 = 0o40000;
/// Flags for what a program writes.
pub(super) const OPOST: u32 = 0o1;
pub(super) const ONLCR: u32 = 0o4;
pub(super) const OCRNL: u32 = 0o10;
/// Flags for the work on lines.
pub(super) const ISIG: u32 = 0o1;
pub(super) const ICANON: u32 = 0o2;
pub(super) const ECHO: u32 = 0o10;
pub(super) const ECHOE: u32 = 0o20;
pub(super) const ECHOK: u32 = 0o40;
pub(super) const ECHONL: u32 = 0o100;
pub(super) const NOFLSH: u32 = 0o200;
pub(super) const ECHOCTL: u32 = 0o1000;
pub(super) const ECHOKE: u32 = 0o4000;
pub(super) const IEXTEN: u32 = 0o100000;

/// The size for `TCGETS`, and that for `TCGETS2` with two speeds behind it.
pub(super) const SIZE: usize = 36;
pub(super) const SIZE_WITH_SPEEDS: usize = 44;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub input: u32,
    pub output: u32,
    pub control: u32,
    pub local: u32,
    pub discipline: u8,
    pub chars: [u8; 19],
    pub speeds: [u32; 2],
}

impl Default for Settings {
    /// As Linux makes a terminal.
    fn default() -> Settings {
        let mut chars = [0; 19];
        for (at, value) in [
            (VINTR, 3),
            (VQUIT, 28),
            (VERASE, 127),
            (VKILL, 21),
            (VEOF, 4),
            (VMIN, 1),
            (VSTART, 17),
            (VSTOP, 19),
            (VSUSP, 26),
            (VREPRINT, 18),
            // Nobody throws output away with a key, but programs see the character.
            (13, 15),
            (VWERASE, 23),
            (VLNEXT, 22),
        ] {
            chars[at] = value;
        }
        Settings {
            input: ICRNL | IXON,
            output: OPOST | ONLCR,
            // 38400 bits in a second, 8 bits for a character, and a receiver.
            control: 0o17 | 0o60 | 0o200,
            local: ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | ECHOKE | IEXTEN,
            discipline: 0,
            chars,
            speeds: [38400; 2],
        }
    }
}

impl Settings {
    /// Reads what a program sets. The speeds stay when they do not come along.
    pub fn read(&mut self, data: &[u8]) -> Option<()> {
        let word = |at: usize| Some(u32::from_le_bytes(data.get(at * 4..at * 4 + 4)?.try_into().ok()?));
        let new = Settings {
            input: word(0)?,
            output: word(1)?,
            control: word(2)?,
            local: word(3)?,
            discipline: *data.get(16)?,
            chars: data.get(17..SIZE)?.try_into().ok()?,
            speeds: [word(9).unwrap_or(self.speeds[0]), word(10).unwrap_or(self.speeds[1])],
        };
        *self = new;
        Some(())
    }

    pub fn write(&self, data: &mut [u8]) -> Option<()> {
        let words = [self.input, self.output, self.control, self.local];
        for (place, word) in data.get_mut(..16)?.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            place.copy_from_slice(&word.to_le_bytes());
        }
        *data.get_mut(16)? = self.discipline;
        data.get_mut(17..SIZE)?.copy_from_slice(&self.chars);
        if let Some(speeds) = data.get_mut(SIZE..SIZE_WITH_SPEEDS) {
            speeds[..4].copy_from_slice(&self.speeds[0].to_le_bytes());
            speeds[4..].copy_from_slice(&self.speeds[1].to_le_bytes());
        }
        Some(())
    }

    /// If a typed byte is the special character at a place. Zero means that there is none.
    pub fn is(&self, at: usize, byte: u8) -> bool {
        self.chars[at] != 0 && self.chars[at] == byte
    }

    pub fn has(&self, flag: u32) -> bool {
        self.local & flag != 0
    }
}
