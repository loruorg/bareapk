//! A driver that lives long keeps nothing of the apps that have ended. This test is alone in its program, because it counts what
//! the whole process has.

use std::io::{BufRead, BufReader, Lines, PipeReader, PipeWriter, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use bareapk::{Runtime, server};
use serde_json::{Value, json};

/// So many run at the same time. A request to the driver could hide that something of an earlier app is left, so all of them end
/// before the count.
const APPS: usize = 10;
const PATIENCE: Duration = Duration::from_secs(30);
/// Windows opens some handles for itself. Each app that is not forgotten has several.
const SLACK: usize = if cfg!(windows) { APPS } else { 0 };

#[derive(Clone, Copy, Debug)]
enum Way {
    /// Another program ends it, and the driver hears nothing before.
    Kill,
    Exit,
    Crash,
    Stop,
}

struct Client {
    requests: PipeWriter,
    answers: Lines<BufReader<PipeReader>>,
    last: u64,
    ended: Vec<Value>,
}

impl Client {
    fn next(&mut self) -> Value {
        let message: Value = serde_json::from_str(&self.answers.next().unwrap().unwrap()).unwrap();
        if message["event"]["event"] == "ended" {
            self.ended.push(message["app"].clone());
        }
        message
    }

    fn ask(&mut self, method: &str, params: &Value) -> Value {
        self.last += 1;
        writeln!(self.requests, "{}", json!({ "id": self.last, "method": method, "params": params }))
            .unwrap();
        loop {
            let message = self.next();
            if message["id"] == self.last {
                return message;
            }
        }
    }

    /// Starts apps and lets all of them end.
    fn round(&mut self, apk: &Path, count: usize, way: Way) {
        let start = |number: usize| json!({ "apk": apk, "profile": number.to_string(), "width": 720, "height": 1280 });
        let apps: Vec<Value> = (0..count)
            .map(|number| {
                let answer = self.ask("start", &start(number));
                assert!(answer["result"]["id"].is_string(), "{answer}");
                answer["result"]["id"].clone()
            })
            .collect();
        let shell = |app: &Value, command: &str| json!({ "app": app, "action": "shell", "arguments": { "command": command } });
        match way {
            Way::Kill => kill(&children()),
            Way::Exit => apps.iter().for_each(|app| drop(self.ask("act", &shell(app, "exit")))),
            Way::Crash => apps.iter().for_each(|app| drop(self.ask("act", &shell(app, "crash")))),
            Way::Stop => apps.iter().for_each(|app| {
                assert_eq!(self.ask("stop", &json!({ "app": app }))["error"], Value::Null);
            }),
        }
        while !apps.iter().all(|app| self.ended.contains(app)) {
            self.next();
        }
    }
}

/// The sessions among the processes that this one has started, also those that have ended and that nobody has waited for.
fn children() -> Vec<String> {
    let own = std::process::id();
    let output = if cfg!(windows) {
        let which = format!("ParentProcessId={own} AND Name LIKE 'bareapk%'");
        let script = format!("(Get-CimInstance Win32_Process -Filter \"{which}\").ProcessId");
        Command::new("powershell").args(["-NoProfile", "-Command", &script]).output()
    } else {
        Command::new("ps").args(["-A", "-o", "ppid=,pid=,comm="]).output()
    };
    let list = String::from_utf8(output.unwrap().stdout).unwrap();
    if cfg!(windows) {
        return list.split_whitespace().map(str::to_owned).collect();
    }
    let is_ours = |fields: &Vec<&str>| fields[0] == own.to_string() && fields[2].contains("bareapk");
    let fields = list.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
    fields.filter(is_ours).map(|fields| fields[1].to_owned()).collect()
}

fn kill(processes: &[String]) {
    let mut command = Command::new(if cfg!(windows) { "taskkill" } else { "kill" });
    if cfg!(windows) {
        command.arg("/F").args(processes.iter().flat_map(|id| ["/PID", id]));
    } else {
        command.arg("-9").args(processes);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{processes:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// How many open files and threads this process has, or handles on Windows. 0 where the system does not tell.
fn held() -> usize {
    if cfg!(windows) {
        let script = format!("(Get-Process -Id {}).HandleCount", std::process::id());
        let output = Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().unwrap();
        return String::from_utf8_lossy(&output.stdout).trim().parse().unwrap();
    }
    ["/proc/self/fd", "/proc/self/task"].iter().filter_map(|f| Some(std::fs::read_dir(f).ok()?.count())).sum()
}

/// Waits until nothing of the apps is left. It asks the driver nothing.
fn until_gone(way: Way, most: usize) {
    let start = Instant::now();
    loop {
        let (children, held) = (children(), held());
        if children.is_empty() && held <= most {
            return;
        }
        let left = format!("{} processes are left, and {held} files and threads or handles", children.len());
        assert!(start.elapsed() < PATIENCE, "after {way:?}, {left}. At most {most} are right");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_driver_keeps_nothing_of_apps_that_have_ended() {
    let folder = tempfile::tempdir().unwrap();
    let apk = folder.path().join("test.apk");
    std::fs::write(&apk, "").unwrap();
    let runtime = Runtime::in_folder(folder.path())
        .unwrap()
        .with_image(folder.path())
        .with_program(env!("CARGO_BIN_EXE_bareapk-test-session"));
    let (input, requests) = std::io::pipe().unwrap();
    let (answers, output) = std::io::pipe().unwrap();
    let sessions = server::Sessions::new(runtime);
    let driver = std::thread::spawn(move || server::serve_driver(sessions, BufReader::new(input), output));
    let mut client =
        Client { requests, answers: BufReader::new(answers).lines(), last: 0, ended: Vec::new() };
    // What is made once is made in the first rounds.
    for way in [Way::Kill, Way::Exit, Way::Crash, Way::Stop] {
        client.round(&apk, 2, way);
        until_gone(way, usize::MAX);
    }
    std::thread::sleep(Duration::from_millis(500));
    let before = held();
    for way in [Way::Kill, Way::Exit, Way::Crash, Way::Stop] {
        client.round(&apk, APPS, way);
        until_gone(way, before + SLACK);
    }
    drop(client.requests);
    driver.join().unwrap().unwrap();
}
