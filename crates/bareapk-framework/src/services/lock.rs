//! The screen lock: a PIN that a person can give the device. An app can then ask if the person at the computer is the one of
//! this profile, and a key can wait for the answer. Without a PIN the device is one without a screen lock.
//!
//! It keeps out nobody who can read the files of the profile, because the keys lie there too.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::kept;

/// File in the profile.
const FILE: &str = "lock.json";
/// How many digits a PIN can have, as on a phone.
const DIGITS: std::ops::RangeInclusive<usize> = 4..=16;
/// So many rounds make each try slow for a program that has only the file.
const ROUNDS: u32 = 100_000;
/// After so many wrong tries, a person has to wait before each next one.
const TRIES: u32 = 5;
const PAUSE: i64 = 30_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pin {
    salt: [u8; 16],
    hash: [u8; 32],
    rounds: u32,
    /// The number by which keys know the person. A change of the PIN keeps it. Never 0.
    person: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    pin: Option<Pin>,
    /// Wrong tries since the last right one.
    wrong: u32,
    /// No try counts before this time, in milliseconds since 1970.
    until: i64,
}

/// The answer to a try.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Try {
    Right,
    Wrong,
    /// It did not count. So many seconds are left.
    Wait(i64),
}

pub(crate) struct Lock {
    file: PathBuf,
    saved: Mutex<Saved>,
    /// When a person has given the PIN last, on the clock that no setting changes.
    last: Mutex<Option<i64>>,
    /// Numbers of operations that a person has allowed. Each is good for one.
    allowed: Mutex<HashSet<i64>>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Lock>>);

pub(crate) fn lock(env: &Env) -> Arc<Lock> {
    let session = crate::session::session(env);
    let path = || session.options.profile.join(FILE);
    kept::slot(&session.state::<Slot>().0, path, |file, saved| Arc::new(Lock::new(file, saved))).clone()
}

/// Milliseconds since the start of the device.
pub(crate) fn since_start(env: &Env) -> i64 {
    env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default() / 1_000_000
}

/// Takes the PIN away, and the keys that wait for the person with it, as on a phone.
pub(crate) fn remove(env: &Env) -> Result<(), Thrown> {
    lock(env).clear();
    super::keystore::forget_bound(env)
}

/// `locksettings`, with the answers of a phone.
pub(crate) fn command(env: &Env, words: &[String]) -> Result<String, Thrown> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let at = words.iter().position(|word| *word == "--old");
    let old = at.and_then(|at| words.get(at + 1)).copied();
    let mut plain = words.iter().enumerate().filter(|(n, _)| at.is_none_or(|at| *n != at && *n != at + 1));
    let (name, new) = (plain.next().map_or("", |(_, word)| word), plain.next().map(|(_, word)| *word));
    let (lock, now) = (lock(env), since_start(env));
    // Each of these asks for the old one first.
    if matches!(name, "set-pin" | "clear" | "verify") && lock.is_set() {
        let refusal = match env.blocking(|| lock.check(old.unwrap_or_default(), now)) {
            Try::Right => None,
            Try::Wrong => Some(format!("Old password '{}' didn't match\n", old.unwrap_or("null"))),
            Try::Wait(_) => Some("Request throttled\n".to_owned()),
        };
        if let Some(refusal) = refusal {
            return Ok(refusal);
        }
    }
    Ok(match (name, new) {
        ("set-pin", Some(new)) if is_good(new) => {
            let os = env.vm().os();
            env.blocking(|| lock.set(new, |bytes| os.getrandom(bytes)));
            format!("Pin set to '{new}'\n")
        }
        ("set-pin", _) => {
            "New credential doesn't satisfy admin policies: a PIN has 4 to 16 digits\n".to_owned()
        }
        ("clear", _) => {
            remove(env)?;
            "Lock credential cleared\n".to_owned()
        }
        ("verify", _) => "Lock credential verified successfully\n".to_owned(),
        ("get-disabled", _) => "false\n".to_owned(),
        _ => format!("Unknown command: {name}. There are set-pin, clear, verify and get-disabled\n"),
    })
}

fn wall_clock() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |time| time.as_millis() as i64)
}

/// PBKDF2 with HMAC and SHA-256, for one block.
fn slow_hash(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key = [0; BLOCK];
    if password.len() > BLOCK {
        key[..32].copy_from_slice(&Sha256::digest(password));
    } else {
        key[..password.len()].copy_from_slice(password);
    }
    // Both begin with the key, so that is hashed only once.
    let (inner, outer) =
        (Sha256::new_with_prefix(key.map(|b| b ^ 0x36)), Sha256::new_with_prefix(key.map(|b| b ^ 0x5c)));
    let mac = |text: &[&[u8]]| -> [u8; 32] {
        let mut first = inner.clone();
        text.iter().for_each(|part| first.update(part));
        outer.clone().chain_update(first.finalize()).finalize().into()
    };
    let mut last = mac(&[salt, &1u32.to_be_bytes()]);
    let mut out = last;
    for _ in 1..rounds {
        last = mac(&[&last]);
        out.iter_mut().zip(last).for_each(|(sum, byte)| *sum ^= byte);
    }
    out
}

impl Pin {
    fn new(digits: &str, person: Option<i64>, random: impl Fn(&mut [u8])) -> Self {
        let (mut salt, mut number) = ([0; 16], [0; 8]);
        random(&mut salt);
        random(&mut number);
        let person = person.unwrap_or_else(|| i64::from_le_bytes(number) | 1);
        Self { hash: slow_hash(digits.as_bytes(), &salt, ROUNDS), salt, rounds: ROUNDS, person }
    }

    fn is(&self, digits: &str) -> bool {
        let hash = slow_hash(digits.as_bytes(), &self.salt, self.rounds);
        // As long for each wrong one.
        hash.iter().zip(self.hash).fold(0, |all, (a, b)| all | (a ^ b)) == 0
    }
}

/// Whether a PIN can be used at all.
pub(crate) fn is_good(digits: &str) -> bool {
    DIGITS.contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

impl Lock {
    fn new(file: PathBuf, saved: Saved) -> Self {
        Self { file, saved: Mutex::new(saved), last: Mutex::default(), allowed: Mutex::default() }
    }

    pub fn is_set(&self) -> bool {
        self.saved.lock().pin.is_some()
    }

    /// The number of the person for keys, or 0 without a PIN.
    pub fn person(&self) -> i64 {
        self.saved.lock().pin.as_ref().map_or(0, |pin| pin.person)
    }

    /// Tries a PIN. `now` is a time of [`since_start`]. It takes a while, so the caller must hold nobody up.
    pub fn check(&self, digits: &str, now: i64) -> Try {
        self.check_at(digits, now, wall_clock())
    }

    fn check_at(&self, digits: &str, now: i64, wall: i64) -> Try {
        let pin = {
            let mut saved = self.saved.lock();
            // A clock that was set back must not keep a person out for longer.
            let left = (saved.until - wall).min(PAUSE);
            if left > 0 {
                return Try::Wait((left + 999) / 1000);
            }
            let Some(pin) = saved.pin.clone() else { return Try::Wrong };
            // It counts before it is known, so nobody can end the program to get more tries.
            saved.wrong += 1;
            if saved.wrong >= TRIES {
                saved.until = wall + PAUSE;
            }
            kept::write(&self.file, &*saved);
            pin
        };
        if !pin.is(digits) {
            return Try::Wrong;
        }
        let mut saved = self.saved.lock();
        (saved.wrong, saved.until) = (0, 0);
        kept::write(&self.file, &*saved);
        *self.last.lock() = Some(now);
        Try::Right
    }

    /// Gives the device a PIN, or another one. The caller has checked the old one.
    pub fn set(&self, digits: &str, random: impl Fn(&mut [u8])) {
        let person = self.saved.lock().pin.as_ref().map(|pin| pin.person);
        let pin = Pin::new(digits, person, random);
        let mut saved = self.saved.lock();
        *saved = Saved { pin: Some(pin), ..Saved::default() };
        kept::write(&self.file, &*saved);
    }

    /// Takes the PIN away. The keys that need the person are lost with it, which is up to the caller.
    pub fn clear(&self) {
        let mut saved = self.saved.lock();
        *saved = Saved::default();
        kept::write(&self.file, &*saved);
        *self.last.lock() = None;
        self.allowed.lock().clear();
    }

    /// Whether the person has given the PIN in the last seconds.
    pub fn was_here(&self, seconds: i32, now: i64) -> bool {
        self.last.lock().is_some_and(|last| now - last <= i64::from(seconds) * 1000)
    }

    /// Lets one operation go on.
    pub fn allow(&self, operation: i64) {
        self.allowed.lock().insert(operation);
    }

    /// Whether a person has allowed an operation. It is good once.
    pub fn take(&self, operation: i64) -> bool {
        self.allowed.lock().remove(&operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(name: &str) -> Lock {
        let file = std::env::temp_dir().join(format!("bareapk-lock-{name}-{}.json", std::process::id()));
        Lock::new(file, Saved::default())
    }

    fn count(buffer: &mut [u8]) {
        buffer.iter_mut().zip(1..).for_each(|(byte, n)| *byte = n);
    }

    #[test]
    fn the_hash_is_that_of_the_standard() {
        // From RFC 7914, section 11.
        let hash = slow_hash(b"passwd", b"salt", 1);
        assert_eq!(hash[..8], [0x55, 0xac, 0x04, 0x6e, 0x56, 0xe3, 0x08, 0x9f]);
        let hash = slow_hash(b"Password", b"NaCl", 80_000);
        assert_eq!(hash[..8], [0x4d, 0xdc, 0xd8, 0xf6, 0x0b, 0x98, 0xbe, 0x21]);
    }

    #[test]
    fn a_pin_has_digits_only() {
        assert!(is_good("0000") && is_good("1234567890123456"));
        assert!(!is_good("123") && !is_good("12345678901234567") && !is_good("12a4") && !is_good("１２３４"));
    }

    #[test]
    fn wrong_tries_cost_time() {
        let lock = lock("tries");
        assert_eq!((lock.is_set(), lock.person(), lock.check_at("1234", 0, 0)), (false, 0, Try::Wrong));
        lock.set("1234", count);
        assert!(lock.is_set() && lock.person() != 0);
        for _ in 0..TRIES {
            assert_eq!(lock.check_at("4321", 5, 1000), Try::Wrong);
        }
        // Also the right one does not count now.
        assert_eq!(lock.check_at("1234", 6, 1000), Try::Wait(30));
        assert_eq!(lock.check_at("1234", 6, 30_500), Try::Wait(1));
        assert!(!lock.was_here(60, 7));
        assert_eq!(lock.check_at("4321", 7, 31_000), Try::Wrong);
        assert_eq!(lock.check_at("1234", 7, 31_000), Try::Wait(30));
        assert_eq!(lock.check_at("1234", 8, 61_000), Try::Right);
        assert_eq!(lock.check_at("4321", 9, 61_000), Try::Wrong);
        assert_eq!(lock.check_at("1234", 9, 61_000), Try::Right);
        std::fs::remove_file(&lock.file).ok();
    }

    #[test]
    fn keys_know_the_person() {
        let lock = lock("person");
        lock.set("1234", count);
        let person = lock.person();
        assert_eq!(lock.check_at("1234", 10_000, 0), Try::Right);
        assert!(lock.was_here(5, 15_000) && !lock.was_here(5, 15_001));
        lock.set("9876", count);
        assert_eq!(lock.person(), person);
        assert_eq!(lock.check_at("1234", 0, 0), Try::Wrong);
        lock.allow(7);
        assert!(lock.take(7) && !lock.take(7));
        lock.allow(8);
        lock.clear();
        assert!(!lock.is_set() && lock.person() == 0 && !lock.take(8) && !lock.was_here(5, 15_000));
        std::fs::remove_file(&lock.file).ok();
    }
}
