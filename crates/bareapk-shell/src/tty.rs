//! The terminal of the device in which a shell runs, for example that of a terminal app.

use std::sync::Arc;

use bareapk_os::abi::{TCGETS, TCSETSW, TIOCGWINSZ};
use bareapk_os::{Errno, Fd, Os};

use crate::Size;

/// `struct termios` of the kernel: four words with flags, and the special characters from the byte 17 on.
pub(crate) type Settings = [u8; 36];

pub(crate) struct Tty {
    os: Arc<Os>,
    fd: Fd,
    /// How commands find it.
    usual: Settings,
}

impl Tty {
    /// None for a file that is no terminal.
    pub fn new(os: &Arc<Os>, fd: Fd) -> Option<Tty> {
        let mut usual = [0; 36];
        os.ioctl(fd, TCGETS, 0, &mut usual).ok()?;
        Some(Tty { os: os.clone(), fd, usual })
    }

    fn set(&self, mut settings: Settings) {
        // A terminal whose screen has gone keeps its settings, and the next read tells that.
        let _ = self.ask(TCSETSW, &mut settings);
    }

    /// The shell works on the line itself: each key comes at once, nothing of it is shown, and Control and C is a key.
    pub fn edit(&self) {
        // `ICRNL` and `IXON`, and `ISIG`, `ICANON`, `ECHO` and `IEXTEN`.
        const INPUT: u32 = 0o400 | 0o2000;
        const LOCAL: u32 = 0o1 | 0o2 | 0o10 | 0o100000;
        const VTIME: usize = 17 + 5;
        const VMIN: usize = 17 + 6;
        let mut settings = self.usual;
        for (at, off) in [(0, INPUT), (12, LOCAL)] {
            for (byte, off) in settings[at..at + 4].iter_mut().zip(off.to_le_bytes()) {
                *byte &= !off;
            }
        }
        (settings[VMIN], settings[VTIME]) = (1, 0);
        self.set(settings);
    }

    /// A command runs now.
    pub fn leave(&self) {
        self.set(self.usual);
    }

    /// A command has ended well, and the next ones find the terminal as it has left it.
    pub fn keep(&mut self) {
        let mut now = [0; 36];
        if self.ask(TCGETS, &mut now).is_ok() {
            self.usual = now;
        }
    }

    pub fn ask(&self, request: u32, data: &mut [u8]) -> Result<(), Errno> {
        self.os.ioctl(self.fd, request, 0, data).map(drop)
    }

    /// Its path, as `ttyname` finds it.
    pub fn name(&self) -> String {
        let path = self.os.readlink(format!("/proc/self/fd/{}", self.fd)).unwrap_or_default();
        String::from_utf8_lossy(&path).into_owned()
    }

    pub fn size(&self) -> Size {
        let mut data = [0; 8];
        let known = self.ask(TIOCGWINSZ, &mut data).is_ok();
        let number = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
        match (number(2), number(0)) {
            (columns @ 1.., rows @ 1..) if known => Size { columns, rows },
            _ => Size { columns: 80, rows: 24 },
        }
    }

    /// The next byte that somebody types. None when the screen has gone.
    pub fn byte(&self) -> Option<u8> {
        let mut byte = [0];
        loop {
            match self.os.read(self.fd, &mut byte) {
                Ok(1) => return Some(byte[0]),
                // A signal that the shell does not mind.
                Err(Errno::EINTR) if !self.os.has_ended() => {}
                _ => return None,
            }
        }
    }
}
