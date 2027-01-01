//! The console of an emulator: a port beside the one of `adb`, where tools set what a phone gets from the world around it.
//!
//! `adb` looks for emulators at 16 pairs of ports. The even one is the console and the odd one after it is the device, which then
//! has the name `emulator-5554`. Tools send `adb emu` to such a name, and some refuse to use sensors without it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use bareapk_control::Request;
use bareapk_shell::Device;

use crate::server::Shared;

/// The ports of devices that `adb` looks at.
const DEVICES: std::ops::RangeInclusive<u16> = 5555..=5585;
/// No command is longer.
const MOST: u64 = 4096;
/// A person may type here, but nobody keeps the port for ever.
const PATIENCE: Duration = Duration::from_secs(600);
/// Meters. Good reception of satellites.
const ACCURACY: f32 = 5.0;
const HELP: &str = "help, auth, avd name, sensor status, sensor get, sensor set, geo fix, quit";

/// The port of the console that belongs to a device at this port, if `adb` looks for an emulator there.
fn port_beside(device: u16) -> Option<u16> {
    (DEVICES.contains(&device) && device % 2 == 1).then(|| device - 1)
}

/// The name that `adb` gives to a device at this port, if it takes it for an emulator.
pub fn emulator_name(port: u16) -> Option<String> {
    port_beside(port).map(|console| format!("emulator-{console}"))
}

/// What a client of the console has to know.
#[derive(Clone, Debug, Default)]
pub(crate) enum Secret {
    /// Nobody gets in.
    #[default]
    Missing,
    /// Everybody gets in.
    Open,
    /// The text of this file. An empty one lets everybody in, as for an emulator.
    File(PathBuf),
}

impl Secret {
    /// The file where `adb` looks.
    pub fn of_user() -> Secret {
        directories::BaseDirs::new().map_or(Secret::Missing, |folders| {
            Secret::File(folders.home_dir().join(".emulator_console_auth_token"))
        })
    }

    /// Makes the file if there is none, because `adb` sends what it finds there.
    fn prepare(&self) -> io::Result<()> {
        let Secret::File(file) = self else { return Ok(()) };
        if file.exists() {
            return Ok(());
        }
        let mut bytes = [0u8; 12];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // An empty file lets everybody in, so it appears together with its text.
        let new = file.with_extension(std::process::id().to_string());
        let made = options
            .open(&new)
            .and_then(|mut new| new.write_all(text.as_bytes()))
            .and_then(|()| std::fs::hard_link(&new, file));
        let _ = std::fs::remove_file(&new);
        match made {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            other => other,
        }
    }

    /// If somebody with this text gets in. The file is read each time, because a tool may empty it.
    fn lets_in(&self, text: &str) -> bool {
        match self {
            Secret::Missing => false,
            Secret::Open => true,
            Secret::File(file) => std::fs::read_to_string(file).is_ok_and(|known| {
                let known = known.trim();
                known.is_empty() || same(known, text)
            }),
        }
    }

    fn path(&self) -> &Path {
        if let Secret::File(file) = self { file } else { Path::new("no file") }
    }
}

/// Listens beside a device whose port is that of an emulator.
pub(crate) fn listen(device: SocketAddr, secret: &Secret) -> Option<io::Result<TcpListener>> {
    let port = port_beside(device.port()).filter(|_| device.ip() == Ipv4Addr::LOCALHOST)?;
    Some(secret.prepare().and_then(|()| TcpListener::bind((Ipv4Addr::LOCALHOST, port))))
}

/// Tells an `adb` server that already runs about this device, as an emulator does at its start. A server that starts later looks
/// by itself.
pub(crate) fn announce(device: u16) {
    let server =
        std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(5037);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server));
    if let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
        let text = format!("host:emulator:{device}");
        // Without a server there is nobody to tell.
        let _ = write!(stream, "{:04x}{text}", text.len());
    }
}

/// Talks to one client until it goes.
pub(crate) fn serve(client: &TcpStream, shared: &Shared) -> io::Result<()> {
    let secret = &shared.keys.console;
    client.set_read_timeout(Some(PATIENCE))?;
    let mut answers = client;
    let mut lines = BufReader::new(client);
    let mut is_known = secret.lets_in("");
    if is_known {
        answers.write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")?;
    } else {
        let path = secret.path().display();
        write!(
            answers,
            "Android Console: Authentication required\r\n\
             Android Console: type 'auth <auth_token>' to authenticate\r\n\
             Android Console: you can find your <auth_token> in \r\n'{path}'\r\nOK\r\n"
        )?;
    }
    loop {
        let mut line = Vec::new();
        if lines.by_ref().take(MOST).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        // Some tools write a command as for a shell: `1\:2\:3`.
        let line = String::from_utf8_lossy(&line).replace('\\', "");
        let words: Vec<&str> = line.split_whitespace().collect();
        let answer = match words[..] {
            [] => continue,
            ["quit" | "exit"] => return Ok(()),
            ["auth", text] => {
                is_known = is_known || secret.lets_in(text);
                let help = "Android Console: type 'help' for a list of commands".to_owned();
                if is_known { Ok(help) } else { Err("authentication token does not match".to_owned()) }
            }
            ["help"] => Ok(HELP.to_owned()),
            _ if !is_known => Err("authentication required, see `auth`".to_owned()),
            _ => order(&words, shared.device.as_ref()),
        };
        match answer {
            Ok(text) if text.is_empty() => answers.write_all(b"OK\r\n")?,
            Ok(text) => write!(answers, "{text}\r\nOK\r\n")?,
            Err(text) => write!(answers, "KO: {text}\r\n")?,
        }
    }
}

/// Compares in the same time for each text of this length.
fn same(known: &str, text: &str) -> bool {
    known.len() == text.len() && known.bytes().zip(text.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}

/// What the console prints before its `OK`, or why it did not do it.
fn order(words: &[&str], device: &dyn Device) -> Result<String, String> {
    let ask = |request| device.ask(request).map(|_| String::new()).map_err(|failure| failure.message);
    match *words {
        ["avd", "name"] => Ok(device.app().package),
        ["sensor", "status"] => Ok("acceleration: enabled.".to_owned()),
        ["sensor", "get", "acceleration"] => {
            let [x, y, z] = device.acceleration();
            Ok(format!("acceleration = {x}:{y}:{z}"))
        }
        ["sensor", "set", "acceleration", value] => {
            let [x, y, z] = numbers(value.split(':'))?;
            ask(Request::SetAcceleration { x, y, z })
        }
        ["sensor", "get" | "set", name, ..] => {
            Err(format!("unknown sensor name: {name}, only acceleration can be set"))
        }
        ["geo", "fix", longitude, latitude, ref rest @ ..] => {
            let [longitude, latitude] = numbers([longitude, latitude].into_iter())?;
            let [altitude] = numbers([rest.first().copied().unwrap_or("0")].into_iter())?;
            ask(Request::SetLocation { latitude, longitude, altitude, accuracy: ACCURACY })
        }
        _ => Err(format!("unknown command, try one of: {HELP}")),
    }
}

/// Exactly `N` numbers.
fn numbers<'a, T: std::str::FromStr, const N: usize>(
    texts: impl Iterator<Item = &'a str>,
) -> Result<[T; N], String> {
    let all: Vec<T> = texts
        .map(|text| text.parse().map_err(|_| format!("'{text}' is no number")))
        .collect::<Result<_, _>>()?;
    let count = all.len();
    all.try_into().map_err(|_| format!("{N} numbers are necessary, not {count}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ports_of_emulators_have_a_console() {
        assert_eq!(port_beside(5555), Some(5554));
        assert_eq!(port_beside(5585), Some(5584));
        for port in [0, 5553, 5554, 5556, 5587, 51725] {
            assert_eq!(port_beside(port), None, "{port}");
        }
    }

    #[test]
    fn the_file_says_who_gets_in() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("token");
        let secret = Secret::File(file.clone());
        assert!(!secret.lets_in(""));
        secret.prepare().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.len(), 24);
        assert!(secret.lets_in(&text) && !secret.lets_in("") && !secret.lets_in(&text[1..]));
        // The second app takes the file as it is.
        secret.prepare().unwrap();
        assert!(secret.lets_in(&text));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        std::fs::write(&file, "").unwrap();
        assert!(secret.lets_in("") && !Secret::Missing.lets_in(""));
    }

    #[test]
    fn numbers_are_counted_and_read() {
        assert_eq!(numbers::<f32, 3>("1:-2.5:0".split(':')), Ok([1.0, -2.5, 0.0]));
        assert_eq!(numbers::<f32, 3>("1:2".split(':')), Err("3 numbers are necessary, not 2".to_owned()));
        assert_eq!(numbers::<f32, 3>("1:x:2".split(':')), Err("'x' is no number".to_owned()));
    }
}
