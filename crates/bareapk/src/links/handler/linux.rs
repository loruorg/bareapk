//! Linux has a file for each program, which names the schemes of its links.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::super::ticket;

/// How the names of our files begin.
const PREFIX: &str = "bareapk-link-";
/// The line with the folder of the session.
const TICKET: &str = "X-BareAPK-Ticket=";

/// The file of a session, until this value goes.
pub struct Handler {
    file: PathBuf,
}

/// A program of the desktop that prints something.
fn ask(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(arguments).stdin(Stdio::null()).stderr(Stdio::null()).output();
    let output = output.map_err(|error| format!("cannot run {program}: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(format!("{program} has failed ({})", output.status))
    }
}

/// Lets the desktop read the files again.
fn announce(applications: &Path) -> Result<(), String> {
    let folder = applications.to_str().ok_or("the home folder has a name that is no Unicode text")?;
    ask("update-desktop-database", &["-q", folder]).map(drop)
}

/// If another program opens such links.
fn is_taken(scheme: &str) -> Result<bool, String> {
    let program = ask("xdg-mime", &["query", "default", &format!("x-scheme-handler/{scheme}")])?;
    Ok(!program.is_empty() && !program.starts_with(PREFIX))
}

/// A word of the line `Exec`. Quotes come only where they are necessary, because some programs do not understand them.
fn word(text: &str) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || "/._-+,:@=".contains(c);
    if text.chars().all(is_plain) && !text.is_empty() {
        return text.to_owned();
    }
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            // The file has escapes of its own, so each backslash is there two times.
            '"' | '`' | '$' => out.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn entry(ticket: &str, title: &str, schemes: &[String], command: &[String]) -> String {
    let title: String = title.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let words: Vec<String> = command.iter().map(|text| word(text)).collect();
    let kinds: String = schemes.iter().map(|scheme| format!("x-scheme-handler/{scheme};")).collect();
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={} %u\nNoDisplay=true\nMimeType={kinds}\n{TICKET}{ticket}\n",
        title.trim().replace('\\', "\\\\"),
        words.join(" ")
    )
}

/// Removes the files of sessions that have ended without a word. True when there was one.
fn sweep(applications: &Path) -> bool {
    let mut found = false;
    for file in std::fs::read_dir(applications).into_iter().flatten().flatten() {
        if !file.file_name().to_str().is_some_and(|name| name.starts_with(PREFIX)) {
            continue;
        }
        let text = std::fs::read_to_string(file.path()).unwrap_or_default();
        let folder = text.lines().find_map(|line| line.strip_prefix(TICKET));
        if !folder.is_some_and(|folder| ticket::is_alive(Path::new(folder))) {
            found |= std::fs::remove_file(file.path()).is_ok();
        }
    }
    found
}

fn applications() -> Option<PathBuf> {
    Some(directories::BaseDirs::new()?.data_dir().join("applications"))
}

impl Handler {
    /// Puts a session into the list. Gives the schemes that stay with other programs.
    pub fn new(
        ticket: &Path,
        program: &Path,
        title: &str,
        schemes: &[String],
    ) -> Result<(Self, Vec<String>), String> {
        let applications = applications().ok_or("this user has no home folder")?;
        std::fs::create_dir_all(&applications).map_err(|error| error.to_string())?;
        sweep(&applications);
        let (program, arguments) = super::command(ticket, program)?;
        let taken = std::thread::scope(|scope| {
            let asked: Vec<_> = schemes.iter().map(|scheme| scope.spawn(move || is_taken(scheme))).collect();
            let answer = |asked: std::thread::ScopedJoinHandle<'_, _>| {
                asked.join().unwrap_or_else(|_| Err("a thread has failed".into()))
            };
            asked.into_iter().map(answer).collect::<Result<Vec<bool>, String>>()
        })?;
        let pick = |wanted: bool| {
            let with = schemes.iter().zip(&taken).filter(move |(_, taken)| **taken == wanted);
            with.map(|(scheme, _)| scheme.clone()).collect::<Vec<_>>()
        };
        let folder = ticket.to_str().ok_or("the data folder has a name that is no Unicode text")?;
        let name = ticket.file_name().unwrap_or_default().to_string_lossy();
        let command: Vec<String> = std::iter::once(program).chain(arguments).collect();
        let handler = Self { file: applications.join(format!("{PREFIX}{name}.desktop")) };
        std::fs::write(&handler.file, entry(folder, title, &pick(false), &command))
            .map_err(|error| format!("cannot write {}: {error}", handler.file.display()))?;
        announce(&applications)?;
        Ok((handler, pick(true)))
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        // Without the file the desktop finds no program, also when the list still names it.
        let _ = std::fs::remove_file(&self.file);
        let _ = self.file.parent().map(announce);
    }
}

pub fn before_delivery() {
    if let Some(applications) = applications()
        && sweep(&applications)
    {
        // The list is right again when the next session writes it.
        let _ = announce(&applications);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_names_the_schemes_and_the_command() {
        let command = ["/opt/Bare APK/bareapk", "--data", "/home/me/100%/$x", "open", "--"].map(String::from);
        let text = entry("/data/links/1", "My\nMail \\", &["org.example".into(), "ex".into()], &command);
        let lines = [
            "[Desktop Entry]",
            "Type=Application",
            "Name=My Mail \\\\",
            r#"Exec="/opt/Bare APK/bareapk" --data "/home/me/100%%/\\$x" open -- %u"#,
            "NoDisplay=true",
            "MimeType=x-scheme-handler/org.example;x-scheme-handler/ex;",
            "X-BareAPK-Ticket=/data/links/1",
        ];
        assert_eq!(text.lines().collect::<Vec<_>>(), lines);
    }

    #[test]
    fn only_files_of_dead_sessions_go() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str| folder.path().join(name);
        std::fs::write(file("bareapk-link-1.desktop"), format!("{TICKET}{}\n", file("gone").display()))
            .unwrap();
        std::fs::write(file("other.desktop"), "x").unwrap();
        assert!(sweep(folder.path()) && !sweep(folder.path()));
        assert!(file("other.desktop").exists() && !file("bareapk-link-1.desktop").exists());
    }
}
