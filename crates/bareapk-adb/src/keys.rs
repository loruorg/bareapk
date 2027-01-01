//! Who may connect: the public keys that `adb` made for its users.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rsa::{BoxedUint, Pkcs1v15Sign, PublicKey};
use sha1::Sha1;

use crate::console::Secret;

/// Bytes of the number that every key of `adb` has: 2048 bits.
const SIZE: usize = 256;

/// The keys that a server trusts. Files are read when a client connects, because `adb` makes its key at its first start.
#[derive(Clone, Debug, Default)]
pub struct Keys {
    files: Vec<PathBuf>,
    is_open: bool,
    /// For the console of an emulator, which has no keys.
    pub(crate) console: Secret,
}

impl Keys {
    /// The keys of the current user, which `adb` keeps in `~/.android`, and the user's secret for consoles of emulators.
    pub fn of_user() -> Keys {
        let home = directories::BaseDirs::new().map(|folders| folders.home_dir().join(".android"));
        Keys {
            files: home.into_iter().flat_map(|h| [h.join("adbkey.pub"), h.join("adb_keys")]).collect(),
            is_open: false,
            console: Secret::of_user(),
        }
    }

    /// Everybody who reaches the port. Only for tests and closed networks.
    pub fn everybody() -> Keys {
        Keys { files: Vec::new(), is_open: true, console: Secret::Open }
    }

    /// Trusts the keys in one more file. Each line is a key as in `adbkey.pub`.
    #[must_use]
    pub fn with_file(mut self, file: impl Into<PathBuf>) -> Keys {
        self.files.push(file.into());
        self
    }

    /// Takes the secret for the console of an emulator from this file, which is made when it does not exist.
    #[must_use]
    pub fn with_console_file(mut self, file: impl Into<PathBuf>) -> Keys {
        self.console = Secret::File(file.into());
        self
    }

    pub(crate) fn is_open(&self) -> bool {
        self.is_open
    }

    /// If one of the keys has signed this token.
    pub(crate) fn has_signed(&self, token: &[u8], signature: &[u8]) -> bool {
        self.files.iter().flat_map(|file| read(file)).any(|key| {
            // The client signs the token as if it were a SHA-1 hash.
            key.verify(Pkcs1v15Sign::new::<Sha1>(), token, signature).is_ok()
        })
    }
}

fn read(file: &Path) -> Vec<PublicKey> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(parse).collect()
}

/// A line of a key file: Base64 of the number of words, a helper value, the modulus with the lowest byte first, a second
/// helper and the exponent. A name can follow.
fn parse(line: &str) -> Option<PublicKey> {
    let bytes = BASE64_STANDARD.decode(line.split_whitespace().next()?).ok()?;
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if word(0)? as usize * 4 != SIZE {
        return None;
    }
    let modulus = BoxedUint::from_le_slice(bytes.get(8..8 + SIZE)?, SIZE as u32 * 8).ok()?;
    let exponent = BoxedUint::from(u64::from(word(8 + 2 * SIZE)?));
    PublicKey::new(modulus, exponent).ok()
}
