//! `am instrument`: runs the tests of a package that was installed beside the app.

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use crate::device::{Report, Tests};
use crate::io::Done;
use crate::run::Env;

/// How often the command looks if somebody has stopped it.
const LOOK: Duration = Duration::from_millis(100);
/// The name of the text that is meant for a person.
const STREAM: &str = "stream";

/// What the options of the command say.
#[derive(Debug, Default, PartialEq)]
struct Wish {
    waits: bool,
    is_raw: bool,
    arguments: Vec<(String, String)>,
    /// `package/class` or a part of it.
    name: String,
}

fn read(words: &[String]) -> Result<Wish, String> {
    let mut out = Wish::default();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        let mut value = || rest.next().cloned().ok_or_else(|| format!("Argument expected after \"{word}\""));
        match word.as_str() {
            "-w" => out.waits = true,
            "-r" => out.is_raw = true,
            "-e" => out.arguments.push((value()?, value()?)),
            // These change nothing on a device with one user, no hidden methods and no animations of windows.
            "-p" | "--user" | "--abi" | "--profile" => drop(value()?),
            "-m" | "-f" => {
                return Err(format!("the option {word} is not known here. Use -r for output for programs"));
            }
            _ if word.starts_with('-') => {}
            _ => out.name.clone_from(word),
        }
    }
    if out.name.is_empty() {
        Err("Argument expected: the package and the class of the tests".into())
    } else {
        Ok(out)
    }
}

/// Finds the tests by their full name, or by a package that has only one class of them.
fn find(env: &Env, name: &str) -> Result<(String, String), String> {
    let packages = env.device.packages();
    if let Some((package, class)) = name.split_once('/') {
        let class = if class.starts_with('.') { format!("{package}{class}") } else { class.to_owned() };
        let own = packages.iter().find(|p| p.package == package);
        return match own.is_some_and(|p| p.tests.iter().any(|(c, _)| *c == class)) {
            true => Ok((package.to_owned(), class)),
            false => {
                Err(format!("Unable to find instrumentation info for: ComponentInfo{{{package}/{class}}}"))
            }
        };
    }
    let all =
        packages.iter().flat_map(|p| p.tests.iter().map(|(class, _)| (p.package.clone(), class.clone())));
    let mut fitting = all.filter(|(package, class)| package == name || class == name);
    match (fitting.next(), fitting.next()) {
        (Some(only), None) => Ok(only),
        (Some(_), Some(_)) => {
            Err(format!("More than one instrumentation has the name {name}. Use package/class"))
        }
        (None, _) => Err(format!("Unable to find instrumentation info for: {name}")),
    }
}

fn lines(kind: &str, values: &[(String, String)]) -> String {
    values.iter().map(|(key, value)| format!("INSTRUMENTATION_{kind}: {key}={value}\n")).collect()
}

/// A report as the command writes it. A person gets only the text that is meant for people.
fn text(report: &Report, is_raw: bool) -> String {
    let (kind, code_name, code, values) = match report {
        Report::Status { code, values } => ("STATUS", "STATUS_CODE", code, values),
        Report::Finished { code, values } => ("RESULT", "CODE", code, values),
    };
    let pretty = values.iter().find(|(key, _)| key == STREAM).filter(|_| !is_raw);
    match (pretty, report) {
        (Some((_, text)), Report::Status { .. }) => text.clone(),
        (Some((_, text)), Report::Finished { .. }) => format!("{text}\n"),
        (None, _) => lines(kind, values) + &format!("INSTRUMENTATION_{code_name}: {code}\n"),
    }
}

/// The form of an error that tools look for.
fn failure(env: &mut Env, name: &str, reason: &str) -> Done {
    env.print(format!(
        "INSTRUMENTATION_STATUS: Error={reason}\nINSTRUMENTATION_STATUS: id=ActivityManagerService\n\
         INSTRUMENTATION_STATUS_CODE: -1\n"
    ))?;
    env.fail(1, format!("android.util.AndroidException: INSTRUMENTATION_FAILED: {name}"))
}

pub(super) fn run(env: &mut Env, words: &[String]) -> Done {
    let wish = match read(words) {
        Ok(wish) => wish,
        Err(error) => return env.fail(255, format!("Error: {error}")),
    };
    let started = find(env, &wish.name).and_then(|(package, class)| {
        env.device.instrument(Tests { package, class, arguments: wish.arguments.clone() })
    });
    let reports = match started {
        Ok(reports) => reports,
        Err(reason) => return failure(env, &wish.name, &reason),
    };
    if !wish.waits {
        return Ok(0);
    }
    loop {
        env.check()?;
        match reports.recv_timeout(LOOK) {
            Ok(report) => {
                env.print(text(&report, wish.is_raw))?;
                if matches!(report, Report::Finished { .. }) {
                    return Ok(0);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return failure(env, &wish.name, "the process ended before the tests did");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wish(line: &str) -> Result<Wish, String> {
        read(&line.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn options_and_arguments() {
        let found =
            wish("-w -r -e class com.x.Test --user 0 --no-window-animation com.x.test/.Runner").unwrap();
        assert!(found.waits && found.is_raw);
        assert_eq!(found.name, "com.x.test/.Runner");
        assert_eq!(found.arguments, [("class".to_owned(), "com.x.Test".to_owned())]);
        assert!(wish("-w -e class").is_err());
        assert!(wish("-w").is_err());
    }

    #[test]
    fn programs_read_every_value_and_people_read_the_text() {
        let values = vec![("numtests".to_owned(), "2".to_owned()), ("stream".to_owned(), ".".to_owned())];
        let status = Report::Status { code: 1, values: values.clone() };
        assert_eq!(text(&status, false), ".");
        assert_eq!(
            text(&status, true),
            "INSTRUMENTATION_STATUS: numtests=2\nINSTRUMENTATION_STATUS: stream=.\nINSTRUMENTATION_STATUS_CODE: 1\n"
        );
        assert_eq!(text(&Report::Finished { code: -1, values }, false), ".\n");
        let crashed =
            Report::Finished { code: 0, values: vec![("shortMsg".into(), "Process crashed.".into())] };
        assert_eq!(
            text(&crashed, false),
            "INSTRUMENTATION_RESULT: shortMsg=Process crashed.\nINSTRUMENTATION_CODE: 0\n"
        );
    }
}
