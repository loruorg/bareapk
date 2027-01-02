//! Runs parsed commands.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::thread::JoinHandle;

use bareapk_os::abi::{O_APPEND, O_CLOEXEC, O_CREAT, O_DIRECTORY, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY};
use bareapk_os::{Errno, Os, Stat, act_as};

use crate::expand::Fault;
use crate::io::{Capture, Done, Input, Io, Lent, Output, Stop, pipe};
use crate::parse::{Item, Node, Redirect, Target, parse};
use crate::{Device, Executable, Stopper, User};

/// Exit code of what Control and C has ended.
pub(crate) const INTERRUPTED: i32 = 130;
/// The folders with programs.
pub(crate) const PATH: &str = bareapk_os::PROGRAMS;
/// Calls of functions and scripts within each other.
const MOST_DEPTH: usize = 60;

#[derive(Clone, Copy, Default)]
pub(crate) struct Options {
    /// `set -e`
    pub ends_on_error: bool,
    /// `set -u`
    pub strict: bool,
    /// `set -f`
    pub no_files: bool,
    /// `set -x`
    pub trace: bool,
}

/// Everything that a command sees and can change.
#[derive(Clone)]
pub(crate) struct Env {
    /// The kernel of the device. An app that starts again gets another one, and a shell keeps its own.
    os: Arc<Os>,
    pub device: Arc<dyn Device>,
    pub user: User,
    pub folder: String,
    values: BTreeMap<String, String>,
    exported: Vec<String>,
    functions: HashMap<String, Arc<Node>>,
    pub arguments: Vec<String>,
    /// `$0`
    pub name: String,
    pub status: i32,
    pub options: Options,
    pub io: Io,
    pub stopped: Stopper,
    /// The process that the shell is.
    pub process: Option<i32>,
    depth: usize,
    /// Commands that run beside the others. Copies of the environment do not wait for them.
    jobs: Jobs,
}

#[derive(Default)]
struct Jobs(Vec<JoinHandle<i32>>);

impl Clone for Jobs {
    fn clone(&self) -> Self {
        Jobs::default()
    }
}

/// The first bytes of a program with machine code.
const ELF: [u8; 4] = *b"\x7fELF";

/// The first bytes of a file, as the shell of a phone shows them.
fn magic(data: &[u8]) -> String {
    data.iter().take(4).map(|b| format!("{b:02X}")).collect()
}

/// The file of a program: the one that a path names, or the first one in `folders`.
fn program_files(os: &Os, name: &str, folders: &str) -> Option<String> {
    let is_file = |path: &str| os.stat(path).is_ok_and(|s| !s.is_dir());
    if name.contains('/') {
        return is_file(name).then(|| name.to_owned());
    }
    folders.split(':').map(|folder| format!("{folder}/{name}")).find(|path| is_file(path))
}

/// The name of a program that this crate has, for a path such as `/system/bin/ls`.
fn own_name(name: &str) -> &str {
    let folder = name.rsplit_once('/');
    folder
        .filter(|(folder, _)| PATH.split(':').any(|p| p == *folder) || *folder == "/bin")
        .map_or(name, |(_, n)| n)
}

/// If this crate has the program with a name, or with a path such as `/system/bin/ls`.
pub fn is_command(name: &str) -> bool {
    /// Commands of the shell that a phone has as programs too.
    const BOTH: [&str; 8] = ["sh", "echo", "printf", "test", "[", "true", "false", "pwd"];
    let own = own_name(name);
    BOTH.contains(&own) || crate::commands::find(own).is_some()
}

pub(crate) fn find_program(os: &Os, name: &str) -> Option<String> {
    if is_command(name) {
        let is_path = name.contains('/');
        return Some(if is_path { name.to_owned() } else { format!("/system/bin/{name}") });
    }
    program_files(os, name, PATH)
}

impl Env {
    pub fn new(device: Arc<dyn Device>, user: User, io: Io, stopped: Stopper) -> Env {
        let mut env = Env {
            os: device.os(),
            folder: "/".into(),
            values: BTreeMap::new(),
            exported: Vec::new(),
            functions: HashMap::new(),
            arguments: Vec::new(),
            name: "/system/bin/sh".into(),
            status: 0,
            options: Options::default(),
            io,
            stopped,
            process: None,
            depth: 0,
            jobs: Jobs::default(),
            device,
            user,
        };
        if env.user.uid >= bareapk_os::FIRST_APP {
            // A program of an app starts with what the app has.
            let os = env.os.clone();
            os.environment().iter().for_each(|(name, value)| env.export(name, value));
            return env;
        }
        // Programs of Java find their time zones and languages through these.
        for (name, value) in
            env.os.clone().environment().iter().filter(|(name, _)| name.starts_with("ANDROID_"))
        {
            env.export(name, value);
        }
        let name = env.user.name;
        for (name, value) in [
            ("PATH", PATH),
            ("HOME", "/"),
            ("USER", name),
            ("LOGNAME", name),
            ("SHELL", "/bin/sh"),
            ("TERM", "xterm-256color"),
            ("TMPDIR", "/data/local/tmp"),
            ("ANDROID_ROOT", "/system"),
            ("ANDROID_DATA", "/data"),
            ("ANDROID_STORAGE", "/storage"),
            ("EXTERNAL_STORAGE", "/sdcard"),
        ] {
            env.export(name, value);
        }
        env
    }

    pub fn os(&self) -> &Arc<Os> {
        &self.os
    }

    pub fn check(&self) -> Result<(), Stop> {
        if self.stopped.is_stopped() { Err(Stop::Closed) } else { Ok(()) }
    }

    // --- Values ---

    pub fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }

    pub fn set(&mut self, name: &str, value: &str) {
        self.values.insert(name.to_owned(), value.to_owned());
    }

    pub fn export(&mut self, name: &str, value: &str) {
        self.set(name, value);
        self.mark_exported(name);
    }

    pub fn mark_exported(&mut self, name: &str) {
        if !self.exported.iter().any(|n| n == name) {
            self.exported.push(name.to_owned());
        }
    }

    pub fn unset(&mut self, name: &str) {
        self.values.remove(name);
        self.exported.retain(|n| n != name);
        self.functions.remove(name);
    }

    pub fn values(&self) -> impl Iterator<Item = (&String, &String)> {
        self.values.iter()
    }

    /// The values that programs see.
    pub fn environment(&self) -> impl Iterator<Item = (&String, &String)> {
        self.values.iter().filter(|(n, _)| self.exported.contains(n))
    }

    /// The value behind a `$`: also arguments and the signs.
    pub fn look(&self, name: &str) -> Option<String> {
        match name {
            "?" => Some(self.status.to_string()),
            "$" => Some(self.os().getpid().to_string()),
            "!" => Some(self.jobs.0.len().to_string()),
            "#" => Some(self.arguments.len().to_string()),
            "@" | "*" => Some(self.arguments.join(" ")).filter(|a| !a.is_empty()),
            "-" => Some(String::new()),
            "0" => Some(self.name.clone()),
            "PWD" => Some(self.folder.clone()),
            "RANDOM" => Some((self.os().monotonic_nanos() / 100 % 32768).to_string()),
            "SECONDS" => Some((self.os().monotonic_nanos() / 1_000_000_000).to_string()),
            _ if name.bytes().all(|b| b.is_ascii_digit()) => {
                name.parse::<usize>().ok().and_then(|n| self.arguments.get(n.checked_sub(1)?).cloned())
            }
            _ => self.get(name),
        }
    }

    // --- Files ---

    /// The whole path for one that may start at the present folder. `..` stays, because behind a link only the system knows
    /// what it is.
    pub fn path(&self, path: &str) -> String {
        let joined = if path.starts_with('/') { path.to_owned() } else { format!("{}/{path}", self.folder) };
        let parts: Vec<&str> = joined.split('/').filter(|part| !matches!(*part, "" | ".")).collect();
        format!("/{}", parts.join("/"))
    }

    /// The whole path for `cd`, for which `..` is the folder that the path names before it.
    pub fn named_path(&self, path: &str) -> String {
        let whole = self.path(path);
        let mut parts: Vec<&str> = Vec::new();
        for part in whole.split('/').skip(1) {
            match part {
                ".." => drop(parts.pop()),
                _ => parts.push(part),
            }
        }
        format!("/{}", parts.join("/"))
    }

    pub fn stat(&self, path: &str) -> Result<Stat, Errno> {
        self.os().stat(self.path(path))
    }

    pub fn lstat(&self, path: &str) -> Result<Stat, Errno> {
        self.os().lstat(self.path(path))
    }

    /// The names in a folder, without `.` and `..`. A folder that cannot be read has none.
    pub fn names_in(&self, folder: &str) -> Vec<String> {
        self.read_folder(folder).unwrap_or_default()
    }

    pub fn read_folder(&self, folder: &str) -> Result<Vec<String>, Errno> {
        let os = self.os();
        let fd = os.open(self.path(folder), O_CLOEXEC | O_DIRECTORY, 0)?;
        let mut names = Vec::new();
        loop {
            let read = os.next_entries(fd, |entries, _| {
                names.extend(entries.iter().map(|e| e.name.clone()));
                entries.len()
            });
            if !read.is_ok_and(|count| count > 0) {
                break;
            }
        }
        os.close(fd)?;
        names.retain(|n| n != "." && n != "..");
        Ok(names)
    }

    /// Opens a file to read. `-` is the input of the command.
    pub fn open(&self, path: &str) -> Result<Input, Errno> {
        if path == "-" {
            return Ok(self.io.input.clone());
        }
        let path = self.path(path);
        if self.os().stat(&path)?.is_dir() {
            return Err(Errno::EISDIR);
        }
        self.os().open(path, O_RDONLY | O_CLOEXEC, 0).map(|fd| Input::file(self.os(), fd))
    }

    pub fn create(&self, path: &str, append: bool) -> Result<Output, Errno> {
        let how = if append { O_APPEND } else { O_TRUNC };
        let fd = self.os().open(self.path(path), O_WRONLY | O_CREAT | O_CLOEXEC | how, 0o666)?;
        Ok(Output::file(self.os(), fd))
    }

    // --- Output ---

    pub fn print(&self, text: impl AsRef<[u8]>) -> Result<(), Stop> {
        self.io.output.write(text.as_ref())
    }

    /// Writes a line to the errors. Whoever has closed them does not want to know.
    pub fn complain(&self, text: impl std::fmt::Display) {
        let _ = self.io.error.write(format!("{text}\n").as_bytes());
    }

    /// Writes an error and gives an exit code.
    pub fn fail(&self, code: i32, text: impl std::fmt::Display) -> Done {
        self.complain(text);
        Ok(code)
    }

    // --- Commands ---

    pub fn run_text(&mut self, text: &str) -> Done {
        match parse(text) {
            Ok(list) => {
                let done = self.run_list(&list);
                self.wait();
                done
            }
            Err(error) => self.fail(1, format!("{}: {error}", self.name)),
        }
    }

    /// Runs commands from the input as they come, each when it is complete. Programs that keep a shell open write one and wait
    /// for its output.
    pub fn follow_input(&mut self) -> Done {
        let mut text = String::new();
        while let Ok(Some(line)) = self.io.input.line() {
            text += &String::from_utf8_lossy(&line);
            text.push('\n');
            if crate::parse::is_open(&text) {
                continue;
            }
            self.status = self.run_text(&std::mem::take(&mut text))?;
        }
        if text.is_empty() { Ok(self.status) } else { self.run_text(&text) }
    }

    /// Waits for the commands that run beside the others.
    pub fn wait(&mut self) {
        for job in std::mem::take(&mut self.jobs.0) {
            // A thread that ended badly has no exit code to tell.
            let _ = job.join();
        }
    }

    pub fn run_list(&mut self, list: &[Item]) -> Done {
        for item in list {
            self.check()?;
            if item.background {
                let (mut env, node) = (self.clone(), item.node.clone());
                env.io.input = Input::nothing();
                let run = move || act_as(env.user.actor(), || crate::start::code(env.run(&node)));
                match thread().spawn(run) {
                    Ok(job) => self.jobs.0.push(job),
                    Err(e) => self.complain(format!("{}: cannot start a thread: {e}", self.name)),
                }
                self.status = 0;
                continue;
            }
            self.status = self.run(&item.node)?;
            let is_test = matches!(item.node, Node::And(..) | Node::Or(..) | Node::Pipe { not: true, .. });
            if self.options.ends_on_error && self.status != 0 && !is_test {
                return Err(Stop::Exit(self.status));
            }
        }
        Ok(self.status)
    }

    pub fn capture(&mut self, list: &[Item]) -> Result<Vec<u8>, Stop> {
        let capture = Capture::default();
        let mut inner = self.clone();
        inner.io.output = capture.output();
        let status = match inner.run_list(list) {
            Err(Stop::Closed) => return Err(Stop::Closed),
            done => crate::start::code(done),
        };
        inner.wait();
        self.status = status;
        Ok(capture.take())
    }

    /// Reports what went wrong with a word.
    fn fault(&self, fault: Fault) -> Done {
        match fault {
            Fault::Stop(stop) => Err(stop),
            Fault::Text(text) => {
                self.complain(format!("{}: {text}", self.name));
                Err(Stop::Exit(1))
            }
        }
    }

    pub fn run(&mut self, node: &Node) -> Done {
        match node {
            Node::Simple { values, words, redirects } => self.simple(values, words, redirects),
            Node::Pipe { not, parts } => {
                let status = if parts.len() == 1 { self.run(&parts[0])? } else { self.pipe(parts)? };
                Ok(if *not { i32::from(status == 0) } else { status })
            }
            Node::And(a, b) => {
                self.status = self.without_end(a)?;
                if self.status == 0 { self.run(b) } else { Ok(self.status) }
            }
            Node::Or(a, b) => {
                self.status = self.without_end(a)?;
                if self.status == 0 { Ok(0) } else { self.run(b) }
            }
            Node::Group { list, own: false, redirects } => {
                self.redirected(redirects, |env| env.run_list(list))
            }
            Node::Group { list, own: true, redirects } => self.redirected(redirects, |env| {
                let mut inner = env.clone();
                let done = inner.run_list(list);
                inner.wait();
                match done {
                    Err(Stop::Closed) => Err(Stop::Closed),
                    done => Ok(crate::start::code(done)),
                }
            }),
            Node::If { arms, otherwise, redirects } => self.redirected(redirects, |env| {
                for (condition, body) in arms {
                    if env.condition(condition)? == 0 {
                        return env.run_list(body);
                    }
                }
                env.status = 0;
                env.run_list(otherwise)
            }),
            Node::Loop { until, condition, body, redirects } => self.redirected(redirects, |env| {
                let mut status = 0;
                while (env.condition(condition)? == 0) != *until {
                    env.check()?;
                    match env.turn(body) {
                        Ok(Some(code)) => status = code,
                        Ok(None) => return Ok(0),
                        Err(stop) => return Err(stop),
                    }
                }
                Ok(status)
            }),
            Node::For { name, words, body, redirects } => self.redirected(redirects, |env| {
                let fields = match words {
                    Some(words) => match env.fields(words) {
                        Ok(fields) => fields,
                        Err(fault) => return env.fault(fault),
                    },
                    None => env.arguments.clone(),
                };
                let mut status = 0;
                for field in fields {
                    env.check()?;
                    env.set(name, &field);
                    match env.turn(body)? {
                        Some(code) => status = code,
                        None => return Ok(0),
                    }
                }
                Ok(status)
            }),
            Node::Case { word, arms, redirects } => self.redirected(redirects, |env| {
                let text = match env.text(word) {
                    Ok(text) => text,
                    Err(fault) => return env.fault(fault),
                };
                for (patterns, body) in arms {
                    for pattern in patterns {
                        match env.pattern(pattern) {
                            Ok(pattern) if pattern.matches(&text) => {
                                env.status = 0;
                                return env.run_list(body);
                            }
                            Ok(_) => {}
                            Err(fault) => return env.fault(fault),
                        }
                    }
                }
                Ok(0)
            }),
            Node::Function { name, body } => {
                self.functions.insert(name.clone(), Arc::new((**body).clone()));
                Ok(0)
            }
            Node::Number(text) => match self.number(text) {
                Ok(value) => Ok(i32::from(value == 0)),
                Err(fault) => self.fault(fault),
            },
            Node::Test(words) => match crate::test::double(self, words) {
                Ok(is_true) => Ok(i32::from(!is_true)),
                Err(fault) => self.fault(fault),
            },
        }
    }

    /// Runs a command whose failure does not end the program with `set -e`.
    fn without_end(&mut self, node: &Node) -> Done {
        let before = std::mem::take(&mut self.options.ends_on_error);
        let done = self.run(node);
        self.options.ends_on_error = before;
        done
    }

    fn condition(&mut self, list: &[Item]) -> Done {
        let before = std::mem::take(&mut self.options.ends_on_error);
        let done = self.run_list(list);
        self.options.ends_on_error = before;
        done
    }

    /// One turn of a loop. None if the loop ends here.
    fn turn(&mut self, body: &[Item]) -> Result<Option<i32>, Stop> {
        match self.run_list(body) {
            Ok(code) => Ok(Some(code)),
            Err(Stop::Break(1)) => Ok(None),
            Err(Stop::Break(more)) => Err(Stop::Break(more - 1)),
            Err(Stop::Continue(1)) => Ok(Some(0)),
            Err(Stop::Continue(more)) => Err(Stop::Continue(more - 1)),
            Err(stop) => Err(stop),
        }
    }

    fn pipe(&mut self, parts: &[Node]) -> Done {
        let mut input = self.io.input.clone();
        let mut envs = Vec::new();
        for i in 0..parts.len() {
            let mut env = self.clone();
            env.io.input = std::mem::replace(&mut input, Input::nothing());
            if i + 1 < parts.len() {
                let (start, end) = pipe();
                env.io.output = start;
                input = end;
            }
            envs.push(env);
        }
        // Ends of pipes must go when their command is done, so each thread owns its environment.
        let run = |mut env: Env, node: &Node| {
            act_as(env.user.actor(), || {
                let done = env.run(node);
                env.wait();
                crate::start::code(done)
            })
        };
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (env, node) in envs.into_iter().zip(parts) {
                handles.push(thread().spawn_scoped(scope, move || run(env, node)));
            }
            let mut last = Ok(0);
            for handle in handles {
                last = match handle {
                    Ok(handle) => Ok(handle.join().unwrap_or(1)),
                    Err(e) => self.fail(1, format!("{}: cannot start a thread: {e}", self.name)),
                };
            }
            last
        })
    }

    /// Runs something with changed streams.
    fn redirected(&mut self, redirects: &[Redirect], run: impl FnOnce(&mut Env) -> Done) -> Done {
        if redirects.is_empty() {
            return run(self);
        }
        let before = self.io.clone();
        let done = match self.redirect(redirects) {
            Ok(true) => run(self),
            Ok(false) => Ok(1),
            Err(fault) => self.fault(fault),
        };
        self.io = before;
        done
    }

    /// Changes the streams. False if a file cannot be opened, which was reported.
    pub fn redirect(&mut self, redirects: &[Redirect]) -> Result<bool, Fault> {
        for r in redirects {
            let stream = r.stream;
            let (word, how) = match &r.target {
                Target::Text(word) => {
                    self.io.input = Input::text(self.text(word)?);
                    continue;
                }
                Target::Same(word) => {
                    let to = self.text(word)?;
                    let output = match to.as_str() {
                        "-" => Output::nothing(),
                        "2" => self.io.error.clone(),
                        "0" => continue,
                        _ => self.io.output.clone(),
                    };
                    match stream {
                        Some(2) => self.io.error = output,
                        Some(0) if to == "-" => self.io.input = Input::nothing(),
                        Some(0) => {}
                        _ => self.io.output = output,
                    }
                    continue;
                }
                Target::Read(word) => (word, O_RDONLY),
                Target::Write(word) => (word, O_WRONLY | O_CREAT | O_TRUNC),
                Target::Append(word) => (word, O_WRONLY | O_CREAT | O_APPEND),
                Target::Both(word) => (word, O_RDWR | O_CREAT),
            };
            let name = self.text(word)?;
            let fd = match self.os().open(self.path(&name), how | O_CLOEXEC, 0o666) {
                Ok(fd) => fd,
                Err(e) => {
                    let what = if how == O_RDONLY { "open" } else { "create" };
                    self.complain(format!("{}: can't {what} {name}: {}", self.name, e.message()));
                    return Ok(false);
                }
            };
            if stream == Some(0) {
                self.io.input = Input::file(self.os(), fd);
                continue;
            }
            let output = Output::file(self.os(), fd);
            match stream {
                Some(2) => self.io.error = output,
                Some(_) => self.io.output = output,
                None => (self.io.output, self.io.error) = (output.clone(), output),
            }
        }
        Ok(true)
    }

    fn simple(
        &mut self,
        values: &[(String, crate::parse::Word)],
        words: &[crate::parse::Word],
        redirects: &[Redirect],
    ) -> Done {
        let status = std::mem::take(&mut self.status);
        let mut set = Vec::new();
        self.status = status;
        let fields = match self.fields(words) {
            Ok(fields) => fields,
            Err(fault) => return self.fault(fault),
        };
        if !fields.is_empty() || !values.is_empty() {
            self.status = 0;
        }
        for (name, word) in values {
            match self.text(word) {
                Ok(value) => set.push((name.clone(), value)),
                Err(fault) => return self.fault(fault),
            }
            if fields.is_empty()
                && let Some((name, value)) = set.last()
            {
                let (name, value) = (name.clone(), value.clone());
                self.set(&name, &value);
            }
        }
        if self.options.trace {
            let shown = set.iter().map(|(n, v)| format!("{n}={v}")).chain(fields.iter().cloned());
            self.complain(format!("+ {}", shown.collect::<Vec<_>>().join(" ")));
        }
        if fields.is_empty() {
            // The status of `a=$(b)` is that of `b`.
            let status = self.status;
            return self.redirected(redirects, |_| Ok(status));
        }
        if fields[0] == "exec" {
            return self.exec(&fields[1..], redirects);
        }
        self.redirected(redirects, |env| {
            // Values before a command are only for that command.
            let before: Vec<_> =
                set.iter().map(|(n, _)| (n.clone(), env.get(n), env.exported.contains(n))).collect();
            for (name, value) in &set {
                env.export(name, value);
            }
            let done = env.run_words(&fields);
            for (name, value, exported) in before {
                match value {
                    Some(value) => env.set(&name, &value),
                    None => env.unset(&name),
                }
                if !exported {
                    env.exported.retain(|n| *n != name);
                }
            }
            done
        })
    }

    /// `exec`: streams stay changed, and a command takes the place of the shell.
    fn exec(&mut self, words: &[String], redirects: &[Redirect]) -> Done {
        match self.redirect(redirects) {
            Ok(true) => {}
            Ok(false) => return Err(Stop::Exit(1)),
            Err(fault) => return self.fault(fault),
        }
        if words.is_empty() {
            return Ok(0);
        }
        self.run_words(words).and_then(|code| Err(Stop::Exit(code)))
    }

    /// Runs a command whose words are complete.
    pub fn run_words(&mut self, words: &[String]) -> Done {
        self.check()?;
        let Some((name, arguments)) = words.split_first() else { return Ok(0) };
        if let Some(function) = self.functions.get(name).cloned() {
            return self.nested(|env| {
                let before = std::mem::replace(&mut env.arguments, arguments.to_vec());
                let done = env.run(&function);
                env.arguments = before;
                match done {
                    Err(Stop::Return(code)) => Ok(code),
                    done => done,
                }
            });
        }
        let own = own_name(name);
        let command = || crate::commands::find(own).filter(|_| self.app_program(name).is_none());
        if let Some(run) = crate::builtins::find(own).or_else(command) {
            return self.nested(|env| run(env, arguments));
        }
        self.script(name, arguments)
    }

    fn nested(&mut self, run: impl FnOnce(&mut Env) -> Done) -> Done {
        if self.depth >= MOST_DEPTH {
            return self.fail(1, format!("{}: commands are nested too deeply", self.name));
        }
        self.depth += 1;
        let done = run(self);
        self.depth -= 1;
        done
    }

    /// Where programs are searched. Apps put their own folders into it.
    fn folders(&self) -> String {
        self.get("PATH").unwrap_or_else(|| PATH.to_owned())
    }

    /// A program of the app that comes before one of the system with the same name, because its folder does.
    fn app_program(&self, name: &str) -> Option<String> {
        let folders = self.folders();
        let of_app = |folder: &&str| PATH.split(':').all(|system| system != *folder);
        let first: Vec<&str> = folders.split(':').take_while(of_app).collect();
        if name.contains('/') || first.is_empty() {
            return None;
        }
        program_files(self.os(), name, &first.join(":"))
    }

    /// What a name runs, for `which`.
    pub fn find_program(&self, name: &str) -> Option<String> {
        let of_system = || find_program(self.os(), name);
        self.app_program(name).or_else(of_system).or_else(|| program_files(self.os(), name, &self.folders()))
    }

    /// Runs a file of the device as a program of the shell.
    fn script(&mut self, name: &str, arguments: &[String]) -> Done {
        let name_or_path = if name.contains('/') { self.path(name) } else { name.to_owned() };
        let Some(path) = program_files(self.os(), &name_or_path, &self.folders()) else {
            let text = if name.contains('/') { "not found" } else { "inaccessible or not found" };
            return self.fail(127, format!("{}: {name}: {text}", self.name));
        };
        let begins = |input: &Input| {
            let mut head = Vec::new();
            while head.len() < ELF.len() {
                let mut part = [0; ELF.len()];
                match input.read(&mut part[head.len()..])? {
                    0 => break,
                    count => head.extend_from_slice(&part[head.len()..][..count]),
                }
            }
            std::io::Result::Ok(head)
        };
        let read = self.open(&path).map(|input| {
            let mut data = begins(&input)?;
            if data != ELF {
                data.extend(input.all()?);
            }
            std::io::Result::Ok(data)
        });
        let data = match read {
            Ok(Ok(data)) => data,
            _ => return self.fail(126, format!("{}: {name}: can't read", self.name)),
        };
        if data == ELF {
            return self.machine(path, name, arguments);
        }
        if data.contains(&0) {
            return self.fail(126, format!("{}: {name}: not executable: magic {}", self.name, magic(&data)));
        }
        let text = String::from_utf8_lossy(&data).into_owned();
        self.program(&path, arguments, &text)
    }

    /// Runs a program with machine code, which gets the streams of the command as files.
    fn machine(&mut self, path: String, name: &str, arguments: &[String]) -> Done {
        let done = self.with_files(path, name, arguments, |env, program| {
            let done = env.device.execute(program, &env.stopped);
            env.goes_on_after(done.ok());
            done
        });
        self.check()?;
        done.flatten().or_else(|e| self.fail(126, format!("{}: {name}: {}", self.name, e.message())))
    }

    /// A program that was interrupted and has ended by itself lets the line go on. One that the interrupt has ended does not.
    pub(crate) fn goes_on_after(&self, code: Option<i32>) {
        if code.is_some_and(|code| code != INTERRUPTED) {
            self.stopped.go_on();
        }
    }

    /// Lets `run` start a program that gets the streams of the command as files, and waits until all that it has written is there.
    pub(crate) fn with_files<R>(
        &self,
        path: String,
        name: &str,
        arguments: &[String],
        run: impl FnOnce(&Env, Executable) -> R,
    ) -> Result<R, Errno> {
        let os = self.os().clone();
        let input = self.io.input.lend(&os)?;
        let output = self.io.output.lend(&os)?;
        // What goes to the same place keeps its order.
        let error = if self.io.error.is(&self.io.output) { None } else { Some(self.io.error.lend(&os)?) };
        let files = [input.fd(), output.fd(), error.as_ref().unwrap_or(&output).fd()];
        let program = Executable {
            path,
            arguments: std::iter::once(name.to_owned()).chain(arguments.iter().cloned()).collect(),
            environment: self.environment().map(|(n, v)| (n.clone(), v.clone())).collect(),
            folder: self.folder.clone(),
            files,
            user: self.user.actor(),
            joins: self.process,
        };
        let done = run(self, program);
        // What the program has written is on its way until its files are closed.
        [Some(input), Some(output), error].into_iter().flatten().for_each(Lent::close);
        Ok(done)
    }

    /// Runs a program with its own name and arguments, as a new shell.
    pub fn program(&mut self, name: &str, arguments: &[String], text: &str) -> Done {
        self.nested(|env| {
            let mut inner = env.clone();
            inner.options = Options::default();
            inner.functions.clear();
            (inner.name, inner.arguments) = (name.to_owned(), arguments.to_vec());
            match inner.run_text(text) {
                Err(Stop::Closed) => Err(Stop::Closed),
                done => Ok(crate::start::code(done)),
            }
        })
    }
}

/// Threads of the shell need room for nested commands.
fn thread() -> std::thread::Builder {
    std::thread::Builder::new().name("sh".into()).stack_size(4 << 20)
}
