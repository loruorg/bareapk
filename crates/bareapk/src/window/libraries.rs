//! The libraries of the system that a window on Linux needs. Nothing else in the program needs them, so a computer without a
//! desktop can lack them. The event loop would then panic.

use std::ffi::CString;

/// What shows the windows of this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    X11,
    Wayland,
}

/// A library and the packages that have it.
struct Library {
    file: &'static str,
    debian: &'static str,
    fedora: &'static str,
}

const fn library(file: &'static str, debian: &'static str, fedora: &'static str) -> Library {
    Library { file, debian, fedora }
}

const KEYS: Library = library("libxkbcommon.so.0", "libxkbcommon0", "libxkbcommon");
const FOR_X11: [Library; 6] = [
    library("libX11.so.6", "libx11-6", "libX11"),
    library("libX11-xcb.so.1", "libx11-xcb1", "libX11-xcb"),
    library("libXcursor.so.1", "libxcursor1", "libXcursor"),
    library("libXi.so.6", "libxi6", "libXi"),
    KEYS,
    library("libxkbcommon-x11.so.0", "libxkbcommon-x11-0", "libxkbcommon-x11"),
];
const FOR_WAYLAND: [Library; 2] = [library("libwayland-client.so.0", "libwayland-client0", "libwayland-client"), KEYS];

impl Desktop {
    /// The one that the event loop takes. None when there is no desktop, which it says itself.
    fn of(variable: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let is_set = |name| variable(name).is_some_and(|value| !value.is_empty());
        if is_set("WAYLAND_DISPLAY") || is_set("WAYLAND_SOCKET") {
            Some(Self::Wayland)
        } else {
            is_set("DISPLAY").then_some(Self::X11)
        }
    }

    fn libraries(self) -> &'static [Library] {
        match self {
            Self::X11 => &FOR_X11,
            Self::Wayland => &FOR_WAYLAND,
        }
    }
}

/// Whether a window can open. The error names what is missing and how to get it.
pub(super) fn check() -> Result<(), String> {
    match Desktop::of(|name| std::env::var(name).ok()) {
        Some(desktop) => check_for(desktop, is_here),
        None => Ok(()),
    }
}

fn check_for(desktop: Desktop, is_here: impl Fn(&str) -> bool) -> Result<(), String> {
    // The name without a version is there for programs that are being built, and the window takes that one too.
    let plain = |file: &str| file.find(".so").is_some_and(|end| is_here(&file[..end + 3]));
    let missing: Vec<_> =
        desktop.libraries().iter().filter(|l| !is_here(l.file) && !plain(l.file)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let list = |part: fn(&Library) -> &'static str, between: &str| {
        missing.iter().map(|l| part(l)).collect::<Vec<_>>().join(between)
    };
    Err(format!(
        "libraries are missing: {}. Get them with `sudo apt install {}` on Debian and Ubuntu, or with `sudo dnf install {}` on \
         Fedora",
        list(|l| l.file, ", "),
        list(|l| l.debian, " "),
        list(|l| l.fedora, " "),
    ))
}

/// Whether the system finds a library.
fn is_here(file: &str) -> bool {
    let Ok(name) = CString::new(file) else { return false };
    // SAFETY: the name ends with a zero. The libraries above only prepare themselves when they are loaded, and the window loads
    // them next, so they stay.
    let library = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    !library.is_null()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_is_that_of_the_event_loop() {
        let of = |set: &[(&str, &str)]| {
            Desktop::of(|name| set.iter().find(|(n, _)| *n == name).map(|(_, value)| (*value).to_owned()))
        };
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[("DISPLAY", ":0")]), Some(Desktop::X11));
        assert_eq!(of(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")]), Some(Desktop::Wayland));
        assert_eq!(of(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "")]), Some(Desktop::X11));
        assert_eq!(of(&[("DISPLAY", ""), ("WAYLAND_SOCKET", "4")]), Some(Desktop::Wayland));
    }

    #[test]
    fn a_missing_library_is_named_with_its_package() {
        assert_eq!(check_for(Desktop::X11, |_| true), Ok(()));
        let text = check_for(Desktop::X11, |file| !file.starts_with("libxkbcommon-x11")).unwrap_err();
        let expected = "libraries are missing: libxkbcommon-x11.so.0. Get them with `sudo apt install libxkbcommon-x11-0` on \
                        Debian and Ubuntu, or with `sudo dnf install libxkbcommon-x11` on Fedora";
        assert_eq!(text, expected);
        let text = check_for(Desktop::Wayland, |_| false).unwrap_err();
        assert!(text.contains("libwayland-client.so.0, libxkbcommon.so.0"), "{text}");
        // A library can be there without a version in its name.
        assert_eq!(check_for(Desktop::Wayland, |file| file.ends_with(".so")), Ok(()));
    }

    #[test]
    fn the_system_finds_what_it_has() {
        assert!(!is_here("libbareapk-has-no-such.so.9"));
        assert!(!is_here("a\0b"));
    }
}
