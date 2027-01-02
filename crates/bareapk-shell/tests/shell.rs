//! Runs command lines on a device without an app.

mod plain;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{IntentValue, Orientation, Request};
use bareapk_shell::{Shell, Size, Stopper, Streams, User};
use plain::Plain;
use serde_json::json;

/// A stream that keeps what is written to it.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl Write for Kept {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Kept {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Exit code, output and errors of a command.
fn run_on(device: Arc<Plain>, command: &str, input: &str) -> (i32, String, String) {
    let (output, error) = (Kept::default(), Kept::default());
    let streams =
        Streams::new(std::io::Cursor::new(input.as_bytes().to_vec()), output.clone(), error.clone());
    let code = Shell::new(device, User::SHELL).run(command, streams);
    (code, output.text(), error.text())
}

fn run(command: &str) -> (i32, String) {
    let (code, output, _) = run_on(Plain::new(None), command, "");
    (code, output)
}

/// The outputs come from `dash` and the text tools of a Linux system. Where Android differs, they are those of Android.
#[test]
fn commands_do_what_others_do() {
    let mut bad = Vec::new();
    for case in include_str!("cases.txt").split("====\n") {
        let (command, rest) = case.split_once("\n---- ").unwrap();
        let (code, wanted) = rest.split_once('\n').unwrap();
        let got = run(&format!("mkdir -p /tmp/w; cd /tmp/w\n{command}"));
        if got != (code.parse().unwrap(), wanted.to_owned()) {
            bad.push(format!("{command}\n  wanted {code} {wanted:?}\n  got    {} {:?}", got.0, got.1));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn streams_end_commands() {
    assert_eq!(run("yes | head -2"), (0, "y\ny\n".into()));
    assert_eq!(run("logcat | head -1").1, "--------- beginning of main\n");
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let shell = Shell::new(Plain::new(None), User::SHELL);
    assert_eq!(shell.run("yes", Streams::new(std::io::empty(), Closed, Closed)), 141);
    let streams = Streams::new(std::io::empty(), std::io::sink(), std::io::sink());
    let stopper = streams.stopper();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        stopper.stop();
    });
    let start = Instant::now();
    shell.run("while true; do sleep 100; done", streams);
    assert!(start.elapsed() < Duration::from_secs(20));
    assert_eq!(run("timeout 0.1 sleep 30; echo $?"), (0, "124\n".into()));
    assert_eq!(run_on(Plain::new(None), "cat; echo x >&2", "in"), (0, "in".into(), "x\n".into()));
}

#[test]
fn a_recorder_ends_with_a_signal() {
    let device = Plain::new(None);
    let on = |command: &str| run_on(device.clone(), command, "");
    for end in ["killall -INT screenrecord", "kill -2 $(pidof screenrecord)", "pkill -f 'record --size'"] {
        let recorder = {
            let device = device.clone();
            let command = "screenrecord --size 721x1280 --bit-rate 4M /data/local/tmp/film.mp4";
            std::thread::spawn(move || run_on(device, command, ""))
        };
        let start = Instant::now();
        while on("pidof screenrecord").0 != 0 {
            assert!(start.elapsed() < Duration::from_secs(20), "it did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(on("ps -A -o NAME,ARGS | grep -c 'screenrecord --size 721x1280'").1, "1\n");
        assert_eq!(on(end).0, 0, "{end}");
        assert_eq!(recorder.join().unwrap(), (0, String::new(), String::new()));
        assert_eq!(on("cat /data/local/tmp/film.mp4").1, "720x1280 4000000");
        assert_eq!(on("pgrep screenrecord").0, 1);
    }
    assert_eq!(on("screenrecord --time-limit 0.1 /data/local/tmp/film.mp4").0, 2);
    assert_eq!(on("screenrecord -").2, "ERROR: Can only output raw format to stdout\n");
}

#[test]
fn programs_with_machine_code_get_files() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("rose"), b"\x7fELF\x02\x01").unwrap();
    std::fs::write(folder.path().join("thorn"), b"\x01\x00\x02").unwrap();
    let device = Plain::new(Some(folder.path()));
    let (code, output, error) = run_on(device.clone(), "/work/rose a 'b c'; echo \" $?\"", "red");
    assert_eq!((code, output.as_str()), (0, "/work/rose [\"/work/rose\", \"a\", \"b c\"] / 5\n"));
    assert_eq!(error, "red");
    // Its output can go into a file and into a pipe.
    let (_, output, _) = run_on(
        device.clone(),
        "/work/rose >/work/out </dev/null; cat /work/out; /work/rose | tr a-z A-Z",
        "",
    );
    assert_eq!(output, "/work/rose [\"/work/rose\"] //WORK/ROSE [\"/WORK/ROSE\"] /");
    let (code, _, error) = run_on(device, "/work/thorn", "");
    assert_eq!((code, error.as_str()), (126, "/system/bin/sh: /work/thorn: not executable: magic 010002\n"));
}

#[test]
fn a_stopped_command_tells_who_works_for_it() {
    let stopper = Stopper::default();
    let (tell, told) = std::sync::mpsc::channel();
    let hook = |n: i32| {
        let tell = tell.clone();
        move || tell.send(n).unwrap()
    };
    let _first = stopper.then(hook(1));
    drop(stopper.then(hook(2)));
    stopper.stop();
    let _late = stopper.then(hook(3));
    stopper.stop();
    drop(tell);
    assert_eq!(told.into_iter().collect::<Vec<_>>(), [1, 3]);
}

#[test]
fn android_commands_reach_the_session() {
    let device = Plain::new(None);
    let ask = |command: &str| run_on(device.clone(), command, "");
    ask(
        "am start -n com.example/.Main -a a.VIEW --ei n 3; input text 'a%sb'; input keyevent KEYCODE_BACK; wm size 720x1280",
    );
    ask(
        "pm grant com.example android.permission.CAMERA; cmd battery set level 7; svc wifi disable; wm user-rotation lock 1",
    );
    let asked = device.asked.lock().clone();
    let Request::Send(intent) = &asked[0] else { panic!("{asked:?}") };
    assert_eq!(intent.component.as_deref(), Some("com.example.Main"));
    assert_eq!((intent.action.as_deref(), &intent.extras["n"]), (Some("a.VIEW"), &IntentValue::Int(3)));
    assert!(asked.contains(&Request::Text { text: "a b".into() }));
    assert!(asked.contains(&Request::Resize { width: 720, height: 1280, density: 420 }));
    assert!(
        asked.contains(&Request::SetPermission {
            permission: "android.permission.CAMERA".into(),
            granted: true
        })
    );
    assert!(asked.contains(&Request::SetDevice { device: json!({ "battery": { "percent": 7 } }) }));
    ask("wm user-rotation -d 0 lock 0");
    assert!(device.asked.lock().contains(&Request::Rotate { orientation: Orientation::Portrait }));
    let stubborn = "wm set-ignore-orientation-request -d 0 1; wm get-ignore-orientation-request";
    assert_eq!(ask(stubborn), (0, "ignoreOrientationRequest true for displayId=0\n".into(), String::new()));
    let readers = "for a in allow disallow; do cmd notification ${a}_listener a.b/.C; settings get secure enabled_notification_listeners; done";
    assert_eq!(ask(readers).1.lines().next(), Some("a.b/.C"));
    assert_eq!(ask("cmd notification fly").0, 255);
    assert_eq!(ask("am start -n com.example/.Missing").0, 1);
    assert_eq!(ask("am start -n org.other/.Main").2.lines().next(), None);
    assert_eq!(ask("pm path com.example").1, "package:/data/app/com.example/base.apk\n");
    assert_eq!(ask("pm list packages -3").1, "package:com.example\npackage:com.example.test\n");
    let window = "  mCurrentFocus=Window{1 u0 com.example/com.example.Main}\n";
    assert_eq!(ask("dumpsys window windows | grep -E mCurrentFocus").1, window);
    // Tools ask for the services of one package, and whether they work in the foreground.
    let services = |names: &str| {
        ask(&format!("dumpsys activity services {names} | grep -o -E 'ServiceRecord.*|isF.*'")).1
    };
    assert_eq!(
        services("com.example.test"),
        "ServiceRecord{1 u0 com.example.test/org.tool.Server}\nisForeground=true foregroundId=7\n"
    );
    assert_eq!(services("com.example/.Sync"), "ServiceRecord{1 u0 com.example/.Sync}\n");
    assert_eq!(services("").lines().count(), 3);
    assert_eq!(services("org.other"), "");
    // Packages in one process: tools look for the name of each.
    assert_eq!(ask("ps -A -o NAME | grep example").1, "com.example\ncom.example.test\n");
    let same = "test $(pidof com.example) = $(pidof com.example.test) && dumpsys activity processes | grep -c \"$(pidof com.example):com.example\"";
    assert_eq!(ask(same).1, "2\n");
    let front = "dumpsys activity top | grep ACTIVITY | tail -n 1 | sed \"s/ [0-9a-f]* pid=$(pidof com.example)$/ its process/\"";
    assert_eq!(ask(front).1, "  ACTIVITY com.example/.Main its process\n");
    let log = "02-29 12:34:58.000 E/AndroidRuntime(";
    assert!(ask("logcat -d -v time '*:E'").1.contains(log));
    // Each line has the number of the process that wrote it.
    let tags = "logcat -d -v tag --pid $(pidof com.example) | cut -c1-6";
    assert_eq!(ask(tags).1, "------\nI/App \nD/Net \nD/Net \n");
    let other = "logcat -d -v process --pid=$(($(pidof com.example) + 1)) | grep -c FATAL; logcat -d --pid 9";
    assert_eq!(ask(other).1, "1\n");
    assert_eq!(ask("logcat -c; logcat -d").1, "--------- beginning of main\n");
    // `kill` spares what a person sees, which is `com.example`.
    let stops = "am kill com.example; am kill-all; am force-stop --user 0 com.example; logcat -d -v tag -s stopped; logcat -c";
    let stopped = "--------- beginning of main\nI/stopped : com.example.test\nI/stopped : com.example\n";
    assert_eq!(ask(stops).1, stopped);
    assert_eq!(ask("am force-stop").0, 255);
    // Tools read what a receiver has answered.
    let answers = "Broadcast completed: result=-1, data=\"yes\", extras: Bundle[{a=b}]\nBroadcast completed: result=0\n";
    assert_eq!(ask("for a in ask tell; do am broadcast -a $a; done | grep completed").1, answers);
    assert!(ask("am start -S -n com.example/.Main").1.starts_with("Stopping: com.example\nStarting: Intent"));
    assert_eq!(ask("logcat -c; logcat -d").1, "--------- beginning of main\n");
    assert_eq!(
        ask("log -p e -t T hello; logcat -d -v tag -s T").1,
        "--------- beginning of main\nE/T       : hello\n"
    );
    assert_eq!(
        ask("settings put secure a 'b c'; settings get secure a; settings get secure z").1,
        "b c\nnull\n"
    );
    assert!(
        ask("uiautomator dump /tmp/v.xml && cat /tmp/v.xml")
            .1
            .contains("text=\"Hi\" resource-id=\"\" class=\"a.B\"")
    );
    assert_eq!(
        ask("screencap | xxd -p").1,
        "020000000100000001000000010000000909090909090909
"
    );
    assert_eq!(ask("run-as com.example id -u; run-as org.other id").1, "10100\n");
    assert_eq!(ask("content query --uri content://a").1, "Row: 0 _id=1, name=NULL\n");
}

#[test]
fn updates_come_in_all_forms() {
    let device = Plain::new(None);
    let run = |command: &str, input: &str| {
        let (code, output, error) = run_on(device.clone(), command, input);
        (code, output + &error)
    };
    let done = (0, "Success\n".to_owned());
    // As `adb install` does it, with something after the file.
    assert_eq!(run("cmd package 'install' '-r' '-S' '4'", "filerest"), done);
    assert_eq!(run("echo -n one >/data/local/tmp/a.apk; pm install -d -t /data/local/tmp/a.apk", ""), done);
    // As `adb install-multiple` does it.
    let created = "Success: created install session [1]\n";
    assert_eq!(run("cmd package install-create -r -S 7", ""), (0, created.into()));
    let streamed = |n: usize| (0, format!("Success: streamed {n} bytes\n"));
    assert_eq!(run("cmd package install-write -S 4 1 base.apk -", "base"), streamed(4));
    assert_eq!(run("cmd package install-write -S 3 1 split_x.apk -", "x86"), streamed(3));
    assert_eq!(run("cmd package install-commit 1", ""), done);
    let file = |name: &str, text: &str| (name.to_owned(), text.to_owned());
    let wanted = vec![
        (vec![file("base.apk", "file")], false),
        (vec![file("base.apk", "one")], true),
        (vec![file("base.apk", "base"), file("split_x.apk", "x86")], false),
    ];
    assert_eq!(*device.installed.lock(), wanted);

    let failure = |text: &str| (1, format!("Failure [{text}]\n"));
    assert_eq!(run("pm install -S 3", "bad"), failure("INSTALL_PARSE_FAILED_NOT_APK: bad"));
    assert_eq!(run("pm install -S 9", "bad"), failure("INSTALL_FAILED_INVALID_APK: only 3 of 9 bytes came"));
    let missing = "INSTALL_FAILED_INVALID_URI: /none.apk: No such file or directory";
    assert_eq!(run("pm install /none.apk", ""), failure(missing));
    assert_eq!(run("pm install-commit 5", ""), failure("INSTALL_FAILED_INVALID_APK: session 5 has no files"));
    assert_eq!(run("ls -A /data/local/tmp/.install", ""), (0, String::new()));
}

#[test]
fn tests_of_a_package_run_and_report() {
    let run = |command: &str| run_on(Plain::new(None), command, "");
    let list = "instrumentation:com.example.test/com.example.test.Runner (target=com.example)\n";
    assert_eq!(run("pm list instrumentation com.example").1, list);
    assert_eq!(run("pm list instrumentation org.other").1, "");
    assert_eq!(run("pm list packages -3").1, "package:com.example\npackage:com.example.test\n");
    assert_eq!(run("pm path com.example.test").1, "package:/data/app/com.example.test/base.apk\n");

    let raw = "INSTRUMENTATION_STATUS: class=a.B\nINSTRUMENTATION_STATUS_CODE: 1\n\
               INSTRUMENTATION_RESULT: stream=OK (1 test)\nINSTRUMENTATION_CODE: -1\n";
    assert_eq!(
        run("am instrument -w -r -e class a.B com.example.test/.Runner"),
        (0, raw.into(), String::new())
    );
    // A name without a class is enough when there is one class only, and nobody waits without `-w`.
    let pretty = "INSTRUMENTATION_STATUS: a=b\nINSTRUMENTATION_STATUS_CODE: 1\nOK (1 test)\n";
    assert_eq!(run("am instrument -w -e a b com.example.test").1, pretty);
    assert_eq!(run("am instrument com.example.test").1, "");
    let binary = "\n\x0c\x18\x02\"\x08\n\x06\n\x01a\x12\x01b\
                  \x12\x1d\x08\0\x18\x01\"\x17\n\x15\n\x06stream\x12\x0bOK (1 test)";
    assert_eq!(run("am instrument -w -m -e a b com.example.test").1, binary);
    let (code, out, errors) = run("am instrument -w com.example/.Runner");
    assert_eq!(code, 1);
    assert!(
        out.contains(
            "Unable to find instrumentation info for: ComponentInfo{com.example/com.example.Runner}"
        )
    );
    assert_eq!(errors, "android.util.AndroidException: INSTRUMENTATION_FAILED: com.example/.Runner\n");

    assert_eq!(run("pm uninstall com.example.test"), (0, "Success\n".into(), String::new()));
    assert_eq!(run("pm uninstall org.other").1, "Failure [not installed for 0]\n");
}

#[test]
fn a_person_can_edit_a_line() {
    let output = Kept::default();
    // `ehco`, two steps left, delete, forward, and the letter again. Then the line before, by the arrow up.
    let typed = "ehco a\x1b[H\x1b[C\x1b[C\x08\x05\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Chb\x05\x15echo a\r\x1b[A b\rfalse\r\x03\x04";
    let streams =
        Streams::new(std::io::Cursor::new(typed.as_bytes().to_vec()), output.clone(), output.clone());
    let streams = streams.terminal(Size { columns: 80, rows: 24 });
    let code = Shell::new(Plain::new(None), User::SHELL).interact(streams);
    let text = output.text();
    assert!(text.contains("\r\na\r\n") && text.contains("\r\na b\r\n"), "{text:?}");
    assert!(text.contains("bareapk:/ $ ") && text.contains("1|bareapk:/ $ "), "{text:?}");
    assert_eq!(code, 130);
}

#[test]
fn exec_takes_arguments_as_they_are() {
    let shell = Shell::new(Plain::new(None), User::app(10_100));
    let output = Kept::default();
    let words = ["/system/bin/printf", "%s|", "a b", "$x;", "*"].map(str::to_owned);
    let streams = Streams::new(std::io::empty(), output.clone(), std::io::sink());
    assert_eq!(shell.exec(&words, Some("/tmp"), &[], streams), 0);
    assert_eq!(output.text(), "a b|$x;|*|");
    let found = ["logcat", "/system/bin/sh", "su", "/system/xbin/su"].map(|name| shell.find(name));
    assert_eq!(found, [Some("/system/bin/logcat".into()), Some("/system/bin/sh".into()), None, None]);
    let streams = Streams::new(std::io::empty(), std::io::sink(), std::io::sink());
    assert_eq!(shell.exec(&["su".to_owned()], None, &[], streams), 127);
}

#[test]
fn an_open_shell_answers_each_command() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    let (mut answers, output) = std::io::pipe().unwrap();
    let streams = Streams::new(reader, output, std::io::sink());
    let shell = std::thread::spawn(move || {
        Shell::new(Plain::new(None), User::app(10_100)).exec(&["sh".to_owned()], None, &[], streams)
    });
    let mut ask = |command: &str, length: usize| {
        writer.write_all(command.as_bytes()).unwrap();
        let mut answer = vec![0; length];
        std::io::Read::read_exact(&mut answers, &mut answer).unwrap();
        String::from_utf8(answer).unwrap()
    };
    assert_eq!(ask("echo one\n", 4), "one\n");
    assert_eq!(ask("x=2; for i in a b; do\n echo $i$x\ndone\n", 6), "a2\nb2\n");
    assert_eq!(ask("cat <<E\ntext\nE\n", 5), "text\n");
    writer.write_all(b"exit 4\n").unwrap();
    assert_eq!(shell.join().unwrap(), 4);
}

/// Programs from random pieces end with a code and never with a panic.
#[test]
fn random_programs_do_no_harm() {
    const PIECES: [&str; 71] = [
        "echo",
        "a",
        "$x",
        "\"$@\"",
        "${x%a*}",
        "${x:1:2}",
        "${x/a/b}",
        "$((1+x))",
        "$(echo b)",
        "`echo c`",
        "|",
        "&&",
        "||",
        ";",
        "\n",
        "(",
        ")",
        "{",
        "}",
        "if",
        "then",
        "else",
        "fi",
        "for",
        "in",
        "do",
        "done",
        "while",
        "false",
        "true",
        "case",
        "esac",
        ";;",
        "*)",
        ">",
        "/tmp/r",
        "<",
        "2>&1",
        "<<E\n",
        "E\n",
        "'",
        "\"",
        "\\",
        "x=1",
        "[",
        "]",
        "[[",
        "]]",
        "==",
        "-n",
        "!",
        "sed",
        "s/a/b/",
        "grep",
        "[a-",
        "sort",
        "-k",
        "cut",
        "-d",
        "tr",
        "printf",
        "%s%d",
        "%*.3f",
        "find",
        "/tmp",
        "-name",
        "xargs",
        "head",
        "-1",
        "date",
        "+%Y%j%",
    ];
    let device = Plain::new(None);
    let mut state = 0x1234_5678_9abc_def1_u64;
    let start = Instant::now();
    for _ in 0..4000 {
        let mut program = String::new();
        for _ in 0..12 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            program += PIECES[(state >> 20) as usize % PIECES.len()];
            if state & 7 != 0 {
                program.push(' ');
            }
        }
        let streams = Streams::new(std::io::empty(), std::io::sink(), std::io::sink());
        let stopper = streams.stopper();
        // A loop without an end is a correct program too.
        let (tell, told) = std::sync::mpsc::channel::<()>();
        let watch = std::thread::spawn(move || {
            if told.recv_timeout(Duration::from_millis(300)).is_err() {
                stopper.stop();
            }
        });
        Shell::new(device.clone(), User::SHELL).run(&program, streams);
        let _ = tell.send(());
        watch.join().unwrap();
        if start.elapsed() > Duration::from_secs(40) {
            break;
        }
    }
}
