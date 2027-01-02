//! The sounds that the device brings: one for calls, one for messages and one for alarms. Apps play them by the addresses of
//! `RingtoneManager`. They are computed when somebody asks for the first of them.

use bareapk_os::abi::AT_FDCWD;
use bareapk_os::{Actor, Os, act_as};

use crate::files;

const FOLDER: &str = "/product/media/audio";
const ROOT: Actor = Actor { uid: 0, gid: 0, groups: &[] };
const RATE: u32 = 22_050;

/// Start and length in milliseconds, and the frequency in hertz.
type Note = (u32, u32, f32);

struct Sound {
    /// Says what the sound is for.
    folder: &'static str,
    /// The setting with its address, and the property with the name that a phone has for it.
    setting: &'static str,
    property: &'static str,
    /// Its name on a phone that says none.
    title: &'static str,
    notes: &'static [Note],
}

/// Their order gives them their numbers, from 1. The settings of the device have these numbers.
static SOUNDS: [Sound; 3] = [
    Sound {
        folder: "ringtones",
        setting: "ringtone",
        property: "ro.config.ringtone",
        title: "Bell",
        notes: &[
            (0, 700, 659.3),
            (180, 700, 784.0),
            (360, 900, 1046.5),
            (1200, 700, 659.3),
            (1380, 700, 784.0),
            (1560, 900, 1046.5),
        ],
    },
    Sound {
        folder: "notifications",
        setting: "notification_sound",
        property: "ro.config.notification_sound",
        title: "Drop",
        notes: &[(0, 350, 1318.5), (110, 500, 987.8)],
    },
    Sound {
        folder: "alarms",
        setting: "alarm_alert",
        property: "ro.config.alarm_alert",
        title: "Dawn",
        notes: &[(0, 160, 880.0), (200, 160, 880.0), (400, 160, 880.0), (600, 500, 1174.7)],
    },
];

/// What `MediaActionSound` plays: a photo, a camera that has found its focus, and the start and the end of a film. The kind of a
/// sound is in its bytes, so the names can say another one.
static CAMERA: [(&str, &[Note]); 4] = [
    ("camera_click.ogg", &[(0, 12, 2900.0), (4, 24, 1300.0), (70, 14, 2300.0), (74, 30, 950.0)]),
    ("camera_focus.ogg", &[(0, 70, 2093.0), (110, 70, 2093.0)]),
    ("VideoRecord.ogg", &[(0, 140, 1174.7)]),
    ("VideoStop.ogg", &[(0, 110, 1174.7), (150, 140, 880.0)]),
];

/// The settings that have the address of a sound: for calls, messages and alarms.
pub(in super::super) fn is_setting(name: &str) -> bool {
    SOUNDS.iter().any(|sound| sound.setting == name)
}

/// The addresses that the settings of a new device have.
pub(in super::super) fn usual(os: &Os) -> impl Iterator<Item = (&'static str, String)> {
    SOUNDS.iter().zip(1..).map(|(sound, number)| {
        let title = title(os, sound).replace(' ', "%20");
        (sound.setting, format!("content://media/internal/audio/media/{number}?title={title}&canonical=1"))
    })
}

/// The name of a sound. A phone says that of its file, such as `Fresh_start.ogg`.
fn title(os: &Os, sound: &Sound) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ');
    let given = os.property(sound.property).unwrap_or_default();
    match given.rsplit_once('.') {
        Some((name, _)) if !name.is_empty() && name.chars().all(is_plain) => name.replace('_', " "),
        _ => sound.title.to_owned(),
    }
}

/// A WAV file with 16 bits for each sample of its one channel.
fn wave(notes: &[Note]) -> Vec<u8> {
    let at = |millis: u32| (millis * RATE / 1000) as usize;
    let end = notes.iter().map(|(start, length, _)| at(start + length)).max().unwrap_or(0);
    let mut sum = vec![0f32; end];
    for (start, length, pitch) in notes {
        let own = &mut sum[at(*start)..at(start + length)];
        let count = own.len() as f32;
        for (n, sample) in own.iter_mut().enumerate() {
            let turn = n as f32 / RATE as f32 * pitch * std::f32::consts::TAU;
            // A bell: loud at once, then it fades to nothing at the end of the note.
            let left = 1.0 - n as f32 / count;
            *sample += (turn.sin() + 0.3 * (2.0 * turn).sin() + 0.1 * (3.0 * turn).sin()) * left * left;
        }
    }
    let samples: Vec<u8> =
        sum.iter().flat_map(|s| ((s * 9000.0).clamp(-32_000.0, 32_000.0) as i16).to_le_bytes()).collect();
    let length = samples.len() as u32;
    let mut out = Vec::with_capacity(44 + samples.len());
    out.extend(b"RIFF");
    out.extend((36 + length).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    // Plain samples, one channel.
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(length.to_le_bytes());
    out.extend(samples);
    out
}

/// Makes the folder for some of the sounds, and gives its path.
fn folder(os: &Os, name: &str) -> String {
    let make = |path: &str| {
        // It can be there. If it cannot be made, the files in it say why.
        let _ = os.mkdirat(AT_FDCWD, path, 0o755);
        // The process of the app can keep new files for itself.
        let _ = os.chmod(path, 0o755);
    };
    let path = format!("{FOLDER}/{name}");
    ["/product/media", FOLDER, &path].into_iter().for_each(make);
    path
}

fn put(os: &Os, path: &str, notes: &[Note]) -> bareapk_os::Result<()> {
    files::write(os, path, &wave(notes))?;
    os.chmod(path, 0o644)
}

/// Puts the files where a phone has them, and gives their paths.
pub(super) fn make(os: &Os) -> bareapk_os::Result<Vec<String>> {
    act_as(Some(ROOT), || {
        let file = |sound: &Sound| {
            let path = format!("{}/{}.wav", folder(os, sound.folder), title(os, sound));
            put(os, &path, sound.notes).map(|()| path)
        };
        SOUNDS.iter().map(file).collect()
    })
}

/// Puts the sounds of a camera where a phone has them, for an app that uses one.
pub(in crate::services) fn make_for_camera(os: &Os) -> bareapk_os::Result<()> {
    act_as(Some(ROOT), || {
        let folder = folder(os, "ui");
        let missing = CAMERA.iter().map(|(name, notes)| (format!("{folder}/{name}"), notes));
        missing.filter(|(path, _)| os.stat(path).is_err()).try_for_each(|(path, notes)| put(os, &path, notes))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sounds_are_heard() {
        for (name, notes) in SOUNDS.iter().map(|sound| (sound.title, sound.notes)).chain(CAMERA) {
            let file = wave(notes);
            let samples: Vec<i16> =
                file[44..].as_chunks::<2>().0.iter().map(|s| i16::from_le_bytes(*s)).collect();
            assert!(samples.iter().any(|s| *s > 6000), "{name}");
            assert!(samples.iter().all(|s| s.unsigned_abs() < 32_000), "{name} is cut");
            assert_eq!(*samples.last().unwrap() / 100, 0, "{name} ends without a click");
        }
    }

    #[test]
    fn a_phone_has_its_names() {
        let properties = vec![("ro.config.alarm_alert".to_owned(), "Fresh_start.ogg".to_owned())];
        let os = Os::new(bareapk_os::OsConfig { properties, ..Default::default() }).unwrap();
        let all: Vec<_> = usual(&os).map(|(_, address)| address).collect();
        assert_eq!(all[0], "content://media/internal/audio/media/1?title=Bell&canonical=1");
        assert_eq!(all[2], "content://media/internal/audio/media/3?title=Fresh%20start&canonical=1");
    }
}
