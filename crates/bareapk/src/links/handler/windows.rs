//! Windows has a key in the registry for each scheme. Ours go away when the user signs out, also when nobody removes them.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::null,
};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_READ, REG_OPTION_VOLATILE, REG_SZ,
        RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW,
        RegSetKeyValueW,
    },
    UI::{
        Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify},
        WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
    },
};

use super::super::ticket;

/// Where the current user has schemes.
const CLASSES: &str = r"Software\Classes";
/// The value with the folder of the session.
const TICKET: &str = "BareAPK";

/// The keys of a session, until this value goes.
pub struct Handler {
    ticket: PathBuf,
    schemes: Vec<String>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn done(code: WIN32_ERROR) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    Err(format!("the registry refuses it: {}", std::io::Error::from_raw_os_error(code.cast_signed())))
}

/// Makes a key that is gone after the user has signed out.
fn make(path: &str) -> Result<(), String> {
    let (path, mut key) = (wide(path), std::ptr::null_mut());
    // SAFETY: the path ends with a zero and lives during the call, and `key` is a place for the answer.
    done(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_VOLATILE,
            KEY_ALL_ACCESS,
            null(),
            &mut key,
            std::ptr::null_mut(),
        )
    })?;
    // SAFETY: the call before has opened the key.
    done(unsafe { RegCloseKey(key) })
}

fn write(path: &str, name: &str, value: &str) -> Result<(), String> {
    let (path, name, value) = (wide(path), wide(name), wide(value));
    let bytes = size_of_val(&value[..]) as u32;
    // SAFETY: all texts end with a zero and live during the call, and `bytes` is the size of the value.
    done(unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), bytes)
    })
}

/// A text of the registry, if it is there.
fn read(root: HKEY, path: &str, name: &str) -> Option<String> {
    let (path, name) = (wide(path), wide(name));
    let mut text = vec![0u16; 1024];
    loop {
        let mut bytes = size_of_val(&text[..]) as u32;
        let place: *mut c_void = text.as_mut_ptr().cast();
        // SAFETY: the names end with a zero, and `bytes` is the size of the place for the text.
        let code = unsafe {
            RegGetValueW(
                root,
                path.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                place,
                &mut bytes,
            )
        };
        match code {
            ERROR_SUCCESS => break,
            ERROR_MORE_DATA => text.resize(bytes as usize / 2 + 1, 0),
            _ => return None,
        }
    }
    let end = text.iter().position(|unit| *unit == 0).unwrap_or(text.len());
    String::from_utf16(&text[..end]).ok()
}

/// If another program opens such links, or the name means something else.
fn is_taken(scheme: &str) -> bool {
    let (path, mut key) = (wide(scheme), std::ptr::null_mut());
    // SAFETY: the path ends with a zero and lives during the call, and `key` is a place for the answer.
    let code = unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut key) };
    if code == ERROR_SUCCESS {
        // SAFETY: the call before has opened the key.
        unsafe { RegCloseKey(key) };
    }
    code != ERROR_FILE_NOT_FOUND && read(HKEY_CLASSES_ROOT, scheme, TICKET).is_none()
}

fn key_of(scheme: &str) -> String {
    format!(r"{CLASSES}\{scheme}")
}

/// Lets the programs of the desktop read the keys again.
fn announce() {
    // SAFETY: this event has no further values.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}

/// A word of a command. A backslash before the last quote would take that quote away.
fn word(text: &str) -> String {
    let end = if text.ends_with('\\') { "\\" } else { "" };
    format!("\"{text}{end}\"")
}

fn put(scheme: &str, ticket: &str, title: &str, command: &str) -> Result<(), String> {
    let key = key_of(scheme);
    let open = format!(r"{key}\shell\open");
    for path in [&key, &format!(r"{key}\shell"), &open, &format!(r"{open}\command")] {
        make(path)?;
    }
    write(&key, "", &format!("URL:{title}"))?;
    write(&key, "URL Protocol", "")?;
    write(&key, TICKET, ticket)?;
    // Browsers ask with this name if the link may open.
    write(&open, "FriendlyAppName", title)?;
    write(&format!(r"{open}\command"), "", command)
}

impl Handler {
    /// Puts a session into the list. Gives the schemes that stay with other programs.
    pub fn new(
        ticket: &Path,
        program: &Path,
        title: &str,
        schemes: &[String],
    ) -> Result<(Self, Vec<String>), String> {
        let (program, arguments) = super::command(ticket, program)?;
        let words: Vec<String> = std::iter::once(&program).chain(&arguments).map(|text| word(text)).collect();
        let command = format!("{} \"%1\"", words.join(" "));
        let name = ticket.to_str().ok_or("the data folder has a name that is no Unicode text")?;
        let title: String = title.chars().filter(|c| !c.is_control()).collect();
        let (taken, free): (Vec<_>, Vec<_>) = schemes.iter().cloned().partition(|scheme| is_taken(scheme));
        // It removes the keys also when one of them fails.
        let handler = Self { ticket: ticket.to_owned(), schemes: free };
        handler.schemes.iter().try_for_each(|scheme| put(scheme, name, &title, &command))?;
        announce();
        Ok((handler, taken))
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        let others = self.ticket.parent().map(ticket::all).unwrap_or_default();
        for scheme in &self.schemes {
            let link = format!("{scheme}:");
            // Another session with the same command may still need the key. This one has given up its ticket before.
            if !others.iter().any(|other| other.wanted.takes(&link)) {
                // SAFETY: the path ends with a zero and lives during the call. The key is one that `put` has made.
                let _ = done(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key_of(scheme)).as_ptr()) });
            }
        }
        announce();
    }
}

/// The browser has given this program the right to come to the front. The session has the window, so it needs that right.
pub fn before_delivery() {
    // SAFETY: the function takes a number. Without the right the button of the window in the task bar blinks.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows says is the name of the program for a scheme.
    fn name_for_browsers(scheme: &str) -> String {
        use windows_sys::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW};
        let (scheme, mut text) = (wide(scheme), [0u16; 256]);
        let mut len = text.len() as u32;
        // SAFETY: the scheme ends with a zero, and `len` is the room in the text.
        let result = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_FRIENDLYAPPNAME,
                scheme.as_ptr(),
                null(),
                text.as_mut_ptr(),
                &mut len,
            )
        };
        assert_eq!(result, 0);
        String::from_utf16_lossy(&text[..len as usize - 1])
    }

    #[test]
    fn a_scheme_is_there_until_its_session_ends() {
        let scheme = format!("bareapk-test-{}", std::process::id());
        let ticket = std::env::temp_dir().join("links").join(&scheme);
        assert!(!is_taken(&scheme) && is_taken("http") && is_taken("batfile"));
        let all = [scheme.clone(), "http".into()];
        let (handler, taken) =
            Handler::new(&ticket, &std::env::current_exe().unwrap(), "My Mail", &all).unwrap();
        assert_eq!(taken, ["http"]);
        let command = read(HKEY_CLASSES_ROOT, &format!(r"{scheme}\shell\open\command"), "").unwrap();
        assert!(command.ends_with(r#""open" "--" "%1""#) && command.contains(r#" "--data" ""#), "{command}");
        assert_eq!(read(HKEY_CLASSES_ROOT, &scheme, "URL Protocol").as_deref(), Some(""));
        assert_eq!(name_for_browsers(&scheme), "My Mail");
        assert!(!is_taken(&scheme), "one of ours is free for the next session");
        drop(handler);
        assert_eq!(read(HKEY_CLASSES_ROOT, &scheme, TICKET), None);
    }

    #[test]
    fn a_folder_at_the_end_keeps_its_quote() {
        assert_eq!(word(r"C:\a b\c"), r#""C:\a b\c""#);
        assert_eq!(word(r"D:\"), r#""D:\\""#);
    }
}
