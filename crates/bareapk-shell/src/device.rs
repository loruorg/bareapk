//! What the commands need from a device.

use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use bareapk_control::phone::Battery;
use bareapk_control::{Failure, Intent, LogLevel, LogLine, Payload, Reply, Request, ViewNode};
use bareapk_os::{Actor, Errno, Fd, Os};

use crate::{Stopper, Tasks};

/// The app of the device, as the package manager knows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct App {
    /// Package name.
    pub package: String,
    /// Name that a person sees.
    pub label: String,
    /// `android:versionName`
    pub version_name: String,
    /// `android:versionCode`
    pub version_code: i64,
    /// Path of the base APK on the device, followed by those of the splits.
    pub apks: Vec<String>,
    /// Folder of its data.
    pub data: String,
    /// Number of its user.
    pub uid: u32,
    /// Lowest API level.
    pub min_sdk: i32,
    /// API level for which it was made.
    pub target_sdk: i32,
    /// `android:debuggable`
    pub debuggable: bool,
    /// Processor type of its machine code.
    pub abi: Option<String>,
    /// Milliseconds since 1970.
    pub installed_at: i64,
    /// The same for its newest version.
    pub updated_at: i64,
    /// The package that installed it.
    pub installer: Option<String>,
    /// It came with the system.
    pub is_system: bool,
    /// Class that the home screen opens.
    pub main_activity: Option<String>,
    /// Class names of its activities.
    pub activities: Vec<String>,
    /// Class names of its services.
    pub services: Vec<String>,
    /// Class names of its receivers.
    pub receivers: Vec<String>,
    /// Class names of its providers, with their authorities.
    pub providers: Vec<(String, Vec<String>)>,
    /// Permissions that it asks for, and if it has them.
    pub permissions: Vec<(String, bool)>,
    /// Class names of its tests, with the packages that they are for.
    pub tests: Vec<(String, String)>,
}

/// What a film of the screen is like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilmSize {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Bits in a second.
    pub bits: u32,
}

/// A film that is made.
pub trait Film: Send {
    /// Adds a picture with red, green, blue and alpha for each pixel, at a time in microseconds. Without a file, the result
    /// has the bytes of the stream.
    fn add(&mut self, width: u32, height: u32, pixels: Vec<u8>, time: i64) -> Result<Vec<u8>, String>;

    /// Writes the end of the file.
    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// An activity that exists, the highest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityState {
    /// Name of its package.
    pub package: String,
    /// Full class name.
    pub class: String,
    /// `RESUMED`, `PAUSED`, `STOPPED` and so on.
    pub state: &'static str,
    /// Its intent as text.
    pub intent: String,
}

/// What the receivers of a broadcast have left at its end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// The code of the result.
    pub code: i32,
    /// A text.
    pub data: Option<String>,
    /// Names and values, as the platform writes them.
    pub extras: Option<String>,
}

mod screen;
pub use screen::ScreenState;

/// A service that runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceState {
    /// Name of its package.
    pub package: String,
    /// Full class name.
    pub class: String,
    /// Somebody has started it. Else it only has connections.
    pub started: bool,
    /// ID of its notification while it works in the foreground.
    pub foreground: Option<i32>,
}

/// A row of a table: names of columns with values.
pub type Row = Vec<(String, Option<String>)>;

/// A question for a content provider.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum Content {
    Query {
        uri: String,
        columns: Vec<String>,
        selection: Option<String>,
        order: Option<String>,
    },
    /// Values have their type as a letter: `s`, `i`, `l`, `f`, `d`, `b`, `n`.
    Insert {
        uri: String,
        values: Vec<(String, char, String)>,
    },
    Update {
        uri: String,
        values: Vec<(String, char, String)>,
        selection: Option<String>,
    },
    Delete {
        uri: String,
        selection: Option<String>,
    },
    Call {
        uri: String,
        method: String,
        argument: Option<String>,
    },
    Type {
        uri: String,
    },
    Read {
        uri: String,
    },
}

/// Tests that a person wants to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tests {
    /// Name of the package that has them.
    pub package: String,
    /// Full name of their class.
    pub class: String,
    /// Names and values for them.
    pub arguments: Vec<(String, String)>,
}

/// The type of a value in Java.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A text, or something that has only its text here.
    #[default]
    Text,
    /// `int`, also for shorter ones.
    Int,
    /// `long`
    Long,
    /// `float`
    Float,
    /// `double`
    Double,
}

/// A value with a name that tests report.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Said {
    /// Its name.
    pub name: String,
    /// The type of the value.
    pub kind: Kind,
    /// The value as Java writes it.
    pub text: String,
}

impl From<(String, String)> for Said {
    fn from((name, text): (String, String)) -> Self {
        Self { name, kind: Kind::Text, text }
    }
}

/// What tests say while they run. Values have their names in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    /// One step.
    Status {
        /// What happened, as the tests count it.
        code: i32,
        /// What the tests say about it.
        values: Vec<Said>,
    },
    /// The last word.
    Finished {
        /// -1 for tests that came to their end.
        code: i32,
        /// What the tests say about all of it.
        values: Vec<Said>,
    },
}

/// A value for a call of a service by its number.
#[derive(Clone, Debug, PartialEq)]
pub enum CallValue {
    /// `int`
    Int(i32),
    /// `long`
    Long(i64),
    /// `float`
    Float(f32),
    /// `double`
    Double(f64),
    /// `String`
    Text(String),
    /// A binder that is null.
    Null,
}

/// A program with machine code that a command starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Executable {
    /// Its path on the device.
    pub path: String,
    /// The name that it sees as its own, and its arguments.
    pub arguments: Vec<String>,
    /// Names and values of its variables.
    pub environment: Vec<(String, String)>,
    /// Its folder.
    pub folder: String,
    /// Open files of the device for its input, output and errors.
    pub files: [Fd; 3],
    /// Its user. `None` is that of the app.
    pub user: Option<Actor>,
    /// The process of the shell, whose terminal it uses. `None` when the shell is no process of the device.
    pub joins: Option<i32>,
}

/// A class of Java that a command starts in a process of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaProgram {
    /// The name of the process.
    pub process: String,
    /// The class with `main`, as Java writes it.
    pub class: String,
    /// What `main` gets.
    pub arguments: Vec<String>,
    /// Files with classes, with colons between them. Without it, the folder of the program.
    pub class_path: Option<String>,
    /// The command with its files, its folder and its user.
    pub command: Executable,
}

/// A line of the log.
#[derive(Clone, Debug)]
pub struct Logged {
    /// The first line has the number 1.
    pub number: u64,
    /// The process that wrote it.
    pub pid: i32,
    /// What it wrote.
    pub line: LogLine,
}

/// The device around a shell.
pub trait Device: Send + Sync {
    /// Its kernel, with files, properties and clocks.
    fn os(&self) -> Arc<Os>;

    /// A client of `adb` comes, or one of them goes. While one is there, the device goes on when its app has ended.
    fn connected(&self, _comes: bool) {}

    /// Asks the session, as a controller does.
    fn ask(&self, request: Request) -> Result<(Reply, Payload), Failure>;

    /// The views of the window that a person uses, which is the one with the focus. `None` if there is no window.
    fn views_in_use(&self) -> Result<Option<ViewNode>, Failure> {
        match self.ask(Request::ViewTree)? {
            (Reply::ViewTree { mut windows }, _) => Ok(windows.pop()),
            _ => Ok(None),
        }
    }

    /// The app that runs.
    fn app(&self) -> App;

    /// The app that runs, followed by the packages that were installed beside it.
    fn packages(&self) -> Vec<App> {
        vec![self.app()]
    }

    /// Other apps of the phone. They are only entries: nothing of them runs here.
    fn others(&self) -> Vec<App> {
        Vec::new()
    }

    /// The activities that exist, the highest first.
    fn activities(&self) -> Vec<ActivityState>;

    /// The services that run.
    fn services(&self) -> Vec<ServiceState>;

    /// Its screen.
    fn screen(&self) -> ScreenState;

    /// Names of the packages that run now, first that of the process.
    fn running(&self) -> Vec<String> {
        vec![self.app().package]
    }

    /// Those of them that share the first process.
    fn running_in_first(&self) -> Vec<String> {
        self.running()
    }

    /// Numbers and names of the processes of a package, or of all without one.
    fn processes_of(&self, package: Option<&str>) -> Vec<(i32, String)> {
        let all = self.os().runtimes();
        all.into_iter().filter(|(_, name)| package.is_none_or(|package| name == package)).collect()
    }

    /// Sends a broadcast to one receiver after the other, and waits until the last one is done.
    fn broadcast(&self, intent: Intent) -> Result<Answer, String> {
        self.ask(Request::Send(intent)).map(|_| Answer::default()).map_err(|e| e.message)
    }

    /// The values of a table of settings: `system`, `secure` or `global`.
    fn settings(&self, table: &str) -> Vec<(String, String)>;

    /// Sets a value, or removes it.
    fn set_setting(&self, table: &str, name: &str, value: Option<&str>);

    /// The mode of an operation of `AppOpsManager` as a line of text, or with `mode` a new one for it. An error says what is
    /// wrong with the names.
    fn app_op(&self, _package: &str, _op: &str, _mode: Option<&str>) -> Result<String, String> {
        Ok(String::new())
    }

    /// `cmd SERVICE` with these words, for services that know their own commands. Gives the text for the terminal.
    fn command(&self, _service: &str, _words: &[String]) -> Result<String, String> {
        Ok(String::new())
    }

    /// The services of the system in the order of their names, each with its interface.
    fn system_services(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Calls a method of a service by its number. Gives the bytes of the answer, or `None` if there is no such service.
    fn call_service(
        &self,
        _name: &str,
        _code: i32,
        _values: Vec<CallValue>,
    ) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    /// The address of the router.
    fn gateway(&self) -> Option<IpAddr> {
        None
    }

    /// The address of the hardware for the network, which only the command line sees.
    fn hardware_address(&self) -> Option<String> {
        None
    }

    /// Forgets the modes that somebody has set, for one package or for all.
    fn reset_app_ops(&self, _package: Option<&str>) {}

    /// What the device can do, by the names that apps ask for. One with a version is `name=version`.
    fn features(&self) -> Vec<String> {
        Vec::new()
    }

    /// What its accelerometer says, in meters per second squared.
    fn acceleration(&self) -> [f32; 3] {
        [0.0, 0.0, 9.80665]
    }

    /// The keyboards that the app has, as `package/.Class`.
    fn keyboards(&self) -> Vec<String> {
        Vec::new()
    }

    /// Goes back to the keyboard of a new device.
    fn reset_keyboard(&self) {}

    /// Lines of the log after the one with the number `after`. When there is none, it waits for one, at most for `wait`.
    fn logs(&self, after: u64, wait: Duration) -> Vec<Logged>;

    /// Writes a line to the log.
    fn log(&self, level: LogLevel, tag: &str, text: &str);

    /// The commands that go on until somebody ends them.
    fn tasks(&self) -> Tasks;

    /// Begins a film, in H.264. With a file it is an MP4, which the caller closes. Else it is a stream.
    fn film(&self, size: FilmSize, file: Option<Fd>) -> Result<Box<dyn Film>, String>;

    /// The processes that a debugger can ask, by their numbers.
    fn processes_with_java(&self) -> Vec<i32> {
        Vec::new()
    }

    /// Answers a debugger about a process until the connection ends.
    fn debug(&self, pid: i32, _: Box<dyn Read + Send>, _: Box<dyn Write + Send>) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::NotFound, format!("the process {pid} has no Java runtime")))
    }

    /// Forgets the log.
    fn clear_logs(&self);

    /// Runs a program with machine code to its end and gives its exit code. `stopper` can end it earlier.
    fn execute(&self, program: Executable, stopper: &Stopper) -> Result<i32, Errno>;

    /// Runs a program of Java to its end and gives its exit code. `stopper` can end it earlier. An error says why it cannot start.
    fn run_java(&self, _program: JavaProgram, _stopper: &Stopper) -> Result<i32, String> {
        Err("this device has no runtime for it".into())
    }

    /// Writes into the log what all threads of the app do, for `kill -3`.
    fn log_stacks(&self);

    /// If the screen stays as the device is held, whatever activities ask for.
    fn ignores_orientation(&self) -> bool {
        false
    }

    /// Makes the screen listen to activities, or not.
    fn ignore_orientation(&self, on: bool) -> Result<(), Failure>;

    /// The lines of `dumpsys SurfaceFlinger` about the graphics card.
    fn card(&self) -> String {
        String::new()
    }

    /// The battery. A value that the phone does not know is absent.
    fn battery(&self) -> Battery;

    /// Asks a content provider. The answer has rows for a query. All others give one row with the column `result`.
    fn content(&self, question: Content) -> Result<Vec<Row>, String>;

    /// What the app says about its open databases, with the connections of each.
    fn databases(&self) -> String {
        String::new()
    }

    /// Ends what runs of a package. The device goes on. A package that does not run or is not there is no error.
    fn stop(&self, package: &str) -> Result<(), String>;

    /// Deletes the data of a package, with what a person decided about its permissions. The app itself ends.
    fn clear_data(&self, package: &str) -> Result<(), String>;

    /// Gives a package a permission that it has asked for, or takes it away.
    fn set_permission(&self, package: &str, name: &str, granted: bool) -> Result<(), String> {
        let _ = (name, granted);
        Err(format!("Unknown package: {package}"))
    }

    /// Puts another version in the place of the app, which starts again with its data. `files` are paths on the device.
    /// `grant` gives another package all permissions that a person would be asked for.
    /// An error has the form of the package manager, for example `INSTALL_FAILED_INVALID_APK: the reason`.
    fn install(&self, files: &[String], downgrade: bool, grant: bool) -> Result<(), String> {
        let _ = (files, downgrade, grant);
        Err("INSTALL_FAILED_INTERNAL_ERROR: an app cannot install others here".into())
    }

    /// Removes a package that was installed beside the app, with its data.
    fn uninstall(&self, package: &str) -> Result<(), String> {
        let _ = package;
        Err("not installed for 0".into())
    }

    /// Starts the app again with tests. They say what they do until their last word, and then the app starts as before.
    fn instrument(&self, tests: Tests) -> Result<Receiver<Report>, String> {
        let _ = tests;
        Err("an app cannot start tests here".into())
    }
}
