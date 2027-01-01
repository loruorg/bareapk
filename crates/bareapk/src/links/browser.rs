//! Opens an address of the app with the program that the host has for it.

use std::process::{Command, Stdio};

/// Kinds of addresses that a program of the host may get. An app must not start programs or open files with them.
const SCHEMES: [&str; 8] = ["http", "https", "mailto", "tel", "sms", "geo", "market", "magnet"];

fn is_allowed(url: &str) -> bool {
    let scheme = url.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase());
    scheme.is_some_and(|s| SCHEMES.contains(&s.as_str())) && !url.chars().any(char::is_control)
}

/// False for an address that no program of the host may get.
pub fn open(url: &str) -> bool {
    if !is_allowed(url) {
        return false;
    }
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else {
        Command::new("xdg-open")
    };
    command.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Ok(mut child) = command.spawn() {
        // The helper ends at once. Somebody has to take its exit code, or it stays in the list of processes.
        std::thread::spawn(move || child.wait());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_harmless_addresses_leave_the_app() {
        assert!(is_allowed("https://bareapk.com/docs") && is_allowed("MAILTO:a@example.com"));
        for bad in ["file:///etc/passwd", "calc.exe", "javascript:alert(1)", "https://a\nb", "-a Calculator"]
        {
            assert!(!is_allowed(bad), "{bad}");
        }
    }
}
