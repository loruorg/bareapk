//! A device without an app process, for tests of the shell.

use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use bareapk_control::phone::{Battery, Plugged};
use bareapk_control::{
    Failure, FailureKind, Intent, LogLevel, LogLine, NextStart, Orientation, Payload, Reply, Request,
    SessionInfo, ViewNode,
};
use bareapk_os::{Errno, Fd, HostFolder, Mount, Os, OsConfig};
use bareapk_shell::{
    ActivityState, Answer, App, CallValue, Content, Device, Executable, Film, FilmSize, Logged, Report, Row,
    Said, ScreenState, ServiceState, Stopper, Tasks, Tests,
};
use parking_lot::Mutex;

/// The name and the text of a file.
type File = (String, String);

pub struct Plain {
    os: Arc<Os>,
    settings: Mutex<Vec<(String, String, String)>>,
    log: Mutex<Vec<LogLine>>,
    /// What the commands asked the session for.
    pub asked: Mutex<Vec<Request>>,
    /// Files of an update by their names, as they came, and if an older version may come.
    #[allow(dead_code)] // Not each test program installs something.
    pub installed: Mutex<Vec<(Vec<File>, bool)>>,
    /// How many clients of `adb` are connected.
    #[allow(dead_code)] // Not each test program has some.
    pub clients: AtomicUsize,
    /// The screen does not follow activities.
    stubborn: AtomicBool,
    tasks: Tasks,
}

/// Writes what the film is like.
struct Counted {
    os: Arc<Os>,
    size: FilmSize,
    file: Fd,
    pictures: usize,
}

impl Film for Counted {
    fn add(&mut self, width: u32, height: u32, pixels: Vec<u8>, _: i64) -> Result<Vec<u8>, String> {
        assert_eq!((width, height, pixels.len()), (2, 1, 8));
        self.pictures += 1;
        Ok(Vec::new())
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        let FilmSize { width, height, bits } = self.size;
        assert!(self.pictures > 0, "a film without a picture");
        let text = format!("{width}x{height} {bits}");
        self.os.write(self.file, text.as_bytes()).map(drop).map_err(|e| e.message().to_owned())
    }
}

impl Plain {
    /// `folder` of the host is `/work` on the device.
    pub fn new(folder: Option<&Path>) -> Arc<Plain> {
        let mut config = OsConfig::default();
        config.folders.push(("/tmp".into(), 0o1777, 2000, 2000));
        config.folders.push(("/data/local/tmp".into(), 0o777, 2000, 2000));
        config.properties = vec![
            ("ro.product.device".into(), "bareapk".into()),
            ("persist.sys.timezone".into(), "UTC".into()),
            ("ro.build.version.sdk".into(), "34".into()),
        ];
        if let Some(folder) = folder {
            let uid = config.identity.uid;
            config.mounts.push(Mount::host("/work", HostFolder::shared(folder, uid)));
        }
        let os = Os::new(config).expect("a kernel without files starts");
        let line = |level, tag: &str, message: &str, time_ms| LogLine {
            time_ms,
            level,
            tag: tag.into(),
            message: message.into(),
            thread: 7,
        };
        let log = vec![
            line(LogLevel::Info, "App", "started", 1_709_210_096_123),
            line(LogLevel::Debug, "Net", "two\nlines", 1_709_210_097_000),
            line(LogLevel::Error, "AndroidRuntime", "FATAL EXCEPTION: main", 1_709_210_098_000),
        ];
        let settings = vec![("system".into(), "font_scale".into(), "1.0".into())];
        Arc::new(Plain {
            os,
            settings: Mutex::new(settings),
            log: Mutex::new(log),
            asked: Mutex::default(),
            installed: Mutex::default(),
            clients: AtomicUsize::new(0),
            stubborn: AtomicBool::new(false),
            tasks: Tasks::default(),
        })
    }
}

impl Device for Plain {
    fn tasks(&self) -> Tasks {
        self.tasks.clone()
    }

    fn connected(&self, comes: bool) {
        if comes {
            self.clients.fetch_add(1, Ordering::Relaxed);
        } else {
            self.clients.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn film(&self, size: FilmSize, file: Option<Fd>) -> Result<Box<dyn Film>, String> {
        let file = file.ok_or("no stream")?;
        Ok(Box::new(Counted { os: self.os.clone(), size, file, pictures: 0 }))
    }

    fn log_stacks(&self) {}

    fn execute(&self, program: Executable, _: &Stopper) -> Result<i32, Errno> {
        // Shows that the streams and the names have arrived.
        let mut input = [0; 64];
        let count = self.os.read(program.files[0], &mut input)?;
        let shown = format!("{} {:?} {}", program.path, program.arguments, program.folder);
        self.os.write(program.files[1], shown.as_bytes())?;
        self.os.write(program.files[2], &input[..count])?;
        Ok(5)
    }

    fn os(&self) -> Arc<Os> {
        self.os.clone()
    }

    fn system_services(&self) -> Vec<(String, String)> {
        vec![("activity".into(), "android.app.IActivityManager".into())]
    }

    fn call_service(&self, name: &str, code: i32, values: Vec<CallValue>) -> Result<Option<Vec<u8>>, String> {
        let answer = || [code, values.len() as i32].iter().flat_map(|n| n.to_le_bytes()).collect();
        Ok((name == "activity").then(answer))
    }

    fn gateway(&self) -> Option<IpAddr> {
        "192.168.1.1".parse().ok()
    }

    fn hardware_address(&self) -> Option<String> {
        Some("02:11:22:33:44:55".into())
    }

    fn screen(&self) -> ScreenState {
        ScreenState::plain((1080, 2400), 420, 60.0)
    }

    fn ask(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        let reply = match &request {
            Request::Info => Reply::Info(SessionInfo {
                package: "com.example".into(),
                label: "Example".into(),
                version_name: "1.2".into(),
                version_code: 12,
                activity: Some("com.example.Main".into()),
                width: 1080,
                height: 2400,
                density: 420,
                orientation: Orientation::Portrait,
                paused: false,
                is_secure: false,
                abi: Some("arm64-v8a".into()),
                api_level: 34,
                adb: None,
                open_ports: vec![],
                start_image: false,
                app_image: false,
                next_start: NextStart::Open,
            }),
            Request::Screenshot { .. } => {
                return Ok((Reply::Screenshot { width: 2, height: 1, is_secure: false }, vec![9; 8]));
            }
            Request::ViewTree => Reply::ViewTree {
                windows: vec![ViewNode {
                    class: "a.B".into(),
                    text: Some("Hi".into()),
                    ..ViewNode::default()
                }],
            },
            Request::Send(intent) if intent.component.as_deref() == Some("com.example.Missing") => {
                return Err(Failure::new(FailureKind::NotFound, "activity not found"));
            }
            _ => Reply::Done,
        };
        self.asked.lock().push(request);
        Ok((reply, Vec::new()))
    }

    fn app(&self) -> App {
        App {
            package: "com.example".into(),
            label: "Example".into(),
            version_name: "1.2".into(),
            version_code: 12,
            apks: vec!["/data/app/com.example/base.apk".into()],
            data: "/data/local/tmp".into(),
            uid: 10_100,
            min_sdk: 21,
            target_sdk: 34,
            debuggable: true,
            main_activity: Some("com.example.Main".into()),
            activities: vec!["com.example.Main".into()],
            permissions: vec![("android.permission.CAMERA".into(), false)],
            ..App::default()
        }
    }

    fn packages(&self) -> Vec<App> {
        let tests = App {
            package: "com.example.test".into(),
            apks: vec!["/data/app/com.example.test/base.apk".into()],
            tests: vec![("com.example.test.Runner".into(), "com.example".into())],
            uid: 10_100,
            ..App::default()
        };
        vec![self.app(), tests]
    }

    fn instrument(&self, tests: Tests) -> Result<Receiver<Report>, String> {
        let (tell, told) = channel();
        tell.send(Report::Status { code: 1, values: tests.arguments.into_iter().map(Said::from).collect() })
            .unwrap();
        let values = vec![Said::from(("stream".to_owned(), "OK (1 test)".to_owned()))];
        tell.send(Report::Finished { code: -1, values }).unwrap();
        Ok(told)
    }

    fn uninstall(&self, package: &str) -> Result<(), String> {
        if package == "com.example.test" { Ok(()) } else { Err("not installed for 0".into()) }
    }

    fn activities(&self) -> Vec<ActivityState> {
        let intent = "act=android.intent.action.MAIN".into();
        let (package, class) = ("com.example".into(), "com.example.Main".into());
        vec![ActivityState { package, class, state: "RESUMED", intent }]
    }

    fn ignores_orientation(&self) -> bool {
        self.stubborn.load(Ordering::Relaxed)
    }

    fn ignore_orientation(&self, on: bool) -> Result<(), Failure> {
        self.stubborn.store(on, Ordering::Relaxed);
        Ok(())
    }

    fn processes_with_java(&self) -> Vec<i32> {
        vec![4321]
    }

    /// Sends everything back.
    fn debug(
        &self,
        _: i32,
        mut from: Box<dyn Read + Send>,
        mut to: Box<dyn Write + Send>,
    ) -> std::io::Result<()> {
        std::io::copy(&mut from, &mut to).map(drop)
    }

    fn services(&self) -> Vec<ServiceState> {
        let service = |package: &str, class: &str, foreground| ServiceState {
            package: package.into(),
            class: class.into(),
            started: true,
            foreground,
        };
        vec![
            service("com.example", "com.example.Sync", None),
            service("com.example.test", "org.tool.Server", Some(7)),
        ]
    }

    fn running(&self) -> Vec<String> {
        vec!["com.example".into(), "com.example.test".into()]
    }

    fn settings(&self, table: &str) -> Vec<(String, String)> {
        let all = self.settings.lock();
        all.iter().filter(|(t, ..)| t == table).map(|(_, n, v)| (n.clone(), v.clone())).collect()
    }

    fn set_setting(&self, table: &str, name: &str, value: Option<&str>) {
        let mut all = self.settings.lock();
        all.retain(|(t, n, _)| t != table || n != name);
        all.extend(value.map(|v| (table.to_owned(), name.to_owned(), v.to_owned())));
    }

    fn logs(&self, after: u64, _wait: Duration) -> Vec<Logged> {
        // The last line is from another process.
        let pid = |line: &LogLine| self.os.getpid() + i32::from(line.tag == "AndroidRuntime");
        let numbered = self.log.lock().clone().into_iter().zip(1..);
        let all = numbered.map(|(line, number)| Logged { number, pid: pid(&line), line });
        all.filter(|logged| logged.number > after).collect()
    }

    fn log(&self, level: LogLevel, tag: &str, text: &str) {
        let line = LogLine { time_ms: 0, level, tag: tag.into(), message: text.into(), thread: 1 };
        self.log.lock().push(line);
    }

    fn clear_logs(&self) {
        self.log.lock().clear();
    }

    fn battery(&self) -> Battery {
        Battery { percent: Some(80), plugged: Some(Plugged::Ac), ..Battery::default() }
    }

    fn content(&self, question: Content) -> Result<Vec<Row>, String> {
        match question {
            Content::Query { .. } => Ok(vec![vec![("_id".into(), Some("1".into())), ("name".into(), None)]]),
            _ => Err("no provider".into()),
        }
    }

    fn broadcast(&self, intent: Intent) -> Result<Answer, String> {
        if intent.action.as_deref() != Some("ask") {
            return Ok(Answer::default());
        }
        Ok(Answer { code: -1, data: Some("yes".into()), extras: Some("Bundle[{a=b}]".into()) })
    }

    fn stop(&self, package: &str) -> Result<(), String> {
        self.log(LogLevel::Info, "stopped", package);
        Ok(())
    }

    fn clear_data(&self, _package: &str) -> Result<(), String> {
        Ok(())
    }

    fn install(&self, files: &[String], downgrade: bool, _grant: bool) -> Result<(), String> {
        let read = |path: &String| {
            let file = self.os.open(path, 0, 0).unwrap();
            let mut data = vec![0; 100];
            let count = self.os.read(file, &mut data).unwrap();
            self.os.close(file).unwrap();
            let text = String::from_utf8_lossy(&data[..count]).into_owned();
            (path.rsplit('/').next().unwrap().to_owned(), text)
        };
        let files: Vec<_> = files.iter().map(read).collect();
        if files.iter().any(|(_, text)| text == "bad") {
            return Err("INSTALL_PARSE_FAILED_NOT_APK: bad".into());
        }
        self.installed.lock().push((files, downgrade));
        Ok(())
    }
}
