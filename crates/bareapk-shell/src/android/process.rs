//! `app_process`: runs the `main` of a class of Java. Tools use it for programs that call the services of the device.

use crate::device::JavaProgram;
use crate::io::Done;
use crate::run::Env;

const USAGE: &str = "Error: no class name or --zygote supplied.\n\
                     Usage: app_process [java-options] cmd-dir start-class-name [options]";
/// Exit code of a program that has ended itself with `SIGABRT`.
const ABORTED: i32 = 134;

/// What the words of the command ask for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Call {
    class_path: Option<String>,
    /// The name of the process, if it gets another one.
    name: Option<String>,
    class: String,
    arguments: Vec<String>,
}

impl Call {
    /// `None` without a class.
    fn read(words: &[String]) -> Option<Call> {
        const CLASS_PATH: &str = "-Djava.class.path=";
        let mut call = Call::default();
        let mut words = words.iter();
        // Options of the runtime come first. The word after them is a folder, which the platform does not use either.
        loop {
            match words.next()?.as_str() {
                "--" => {
                    words.next()?;
                    break;
                }
                "-cp" | "-classpath" => call.class_path = Some(words.next()?.clone()),
                option if option.starts_with(CLASS_PATH) => {
                    call.class_path = Some(option[CLASS_PATH.len()..].to_owned());
                }
                option if option.starts_with('-') => {}
                _ => break,
            }
        }
        for word in words.by_ref() {
            match word.strip_prefix("--") {
                Some("application") => {}
                Some(option) => call.name = Some(option.strip_prefix("nice-name=")?.to_owned()),
                None => {
                    call.class = word.clone();
                    call.arguments = words.cloned().collect();
                    return Some(call);
                }
            }
        }
        None
    }
}

pub(super) fn app_process(env: &mut Env, words: &[String]) -> Done {
    let Some(call) = Call::read(words) else { return env.fail(ABORTED, USAGE) };
    let of_the_shell = env.environment().find(|(name, _)| *name == "CLASSPATH").map(|(_, path)| path.clone());
    let path = "/system/bin/app_process64";
    let done = env.with_files(path.to_owned(), "app_process", words, |env, command| {
        let program = JavaProgram {
            process: call.name.unwrap_or_else(|| "app_process".to_owned()),
            class: call.class,
            arguments: call.arguments,
            class_path: call.class_path.or(of_the_shell),
            command,
        };
        let done = env.device.run_java(program, &env.stopped);
        env.goes_on_after(done.as_ref().ok().copied());
        done
    });
    env.check()?;
    match done {
        Ok(Ok(code)) => Ok(code),
        Ok(Err(why)) => env.fail(1, format!("app_process: {why}")),
        Err(e) => env.fail(1, format!("app_process: {}", e.message())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Option<Call> {
        Call::read(&line.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn the_words_are_read_as_on_a_phone() {
        let call = |class_path: Option<&str>, name: Option<&str>, class: &str, arguments: &[&str]| {
            Some(Call {
                class_path: class_path.map(str::to_owned),
                name: name.map(str::to_owned),
                class: class.to_owned(),
                arguments: arguments.iter().map(|a| (*a).to_owned()).collect(),
            })
        };
        assert_eq!(read("/ com.tool.Main 1 --name=2"), call(None, None, "com.tool.Main", &["1", "--name=2"]));
        assert_eq!(
            read("-Xmx64m -Djava.class.path=/data/local/tmp/a.jar /system/bin --nice-name=tool:x a.B"),
            call(Some("/data/local/tmp/a.jar"), Some("tool:x"), "a.B", &[])
        );
        assert_eq!(
            read("-cp a.apk:b.apk / --application a.B -c"),
            call(Some("a.apk:b.apk"), None, "a.B", &["-c"])
        );
        assert_eq!(read("-- / a.B"), call(None, None, "a.B", &[]));
        for wrong in ["/", "-cp", "/ --zygote", "-Xmx64m"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }
}
