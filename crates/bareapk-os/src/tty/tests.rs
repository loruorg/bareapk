use std::sync::Arc;

use parking_lot::Mutex;

use super::*;
use crate::{Fd, OsConfig};

fn open(os: &Os) -> (Fd, String) {
    let master = os.open("/dev/ptmx", O_RDWR | O_CLOEXEC, 0).unwrap();
    let mut number = [0; 4];
    os.ioctl(master, TIOCGPTN, 0, &mut number).unwrap();
    let path = format!("/dev/pts/{}", i32::from_le_bytes(number));
    assert_eq!(os.open(&path, O_RDWR, 0), Err(Errno::EIO));
    os.ioctl(master, TIOCSPTLCK, 0, &mut [0; 4]).unwrap();
    (master, path)
}

fn read(os: &Os, fd: Fd) -> Result<String> {
    let mut buffer = [0; 200];
    let count = os.read(fd, &mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer[..count]).into_owned())
}

#[test]
fn what_is_typed_reaches_the_program() {
    let os = Os::new(OsConfig::default()).unwrap();
    let (master, path) = open(&os);
    let slave = os.open(&path, O_RDWR | O_NOCTTY, 0).unwrap();
    assert_eq!(os.write(master, b"ls\r"), Ok(3));
    assert_eq!(read(&os, slave).unwrap(), "ls\n");
    assert_eq!(os.write(slave, b"a\nb"), Ok(3));
    assert_eq!(read(&os, master).unwrap(), "ls\r\na\r\nb");
    // The path and the descriptor say the same, as `ttyname` wants it.
    assert_eq!(os.fstat(slave).unwrap().rdev, os.stat(&path).unwrap().rdev);
    assert_eq!(os.readlink(format!("/proc/self/fd/{slave}")).unwrap(), path.as_bytes());
    let names = |os: &Os| {
        let fd = os.open("/dev/pts", O_RDONLY, 0).unwrap();
        let mut all = vec![];
        os.next_entries(fd, |found, _| {
            all.extend(found.iter().map(|e| e.name.clone()));
            found.len()
        })
        .unwrap();
        os.close(fd).unwrap();
        all
    };
    assert_eq!(names(&os), ["0"]);
    let (second, other) = open(&os);
    assert_eq!((&*other, names(&os).len()), ("/dev/pts/1", 2));
    os.close(second).unwrap();
    assert_eq!(names(&os), ["0"]);
    // A program sets each side, and the screen its size.
    let mut size = [30, 0, 100, 0, 0, 0, 0, 0];
    os.ioctl(master, TIOCSWINSZ, 0, &mut size).unwrap();
    size = [0; 8];
    os.ioctl(slave, TIOCGWINSZ, 0, &mut size).unwrap();
    assert_eq!(size[..4], [30, 0, 100, 0]);
    os.close(slave).unwrap();
    assert_eq!(read(&os, master), Err(Errno::EIO));
    os.close(master).unwrap();
    assert_eq!(os.stat(&path), Err(Errno::ENOENT));
}

#[test]
fn a_program_without_a_screen_reads_its_end() {
    let os = Os::new(OsConfig::default()).unwrap();
    let (master, path) = open(&os);
    let slave = os.open(&path, O_RDWR | O_NONBLOCK, 0).unwrap();
    assert_eq!(read(&os, slave), Err(Errno::EAGAIN));
    let other = os.clone();
    let blocking = os.open(&path, O_RDWR, 0).unwrap();
    let reader = std::thread::spawn(move || read(&other, blocking));
    std::thread::sleep(Duration::from_millis(20));
    os.close(master).unwrap();
    assert_eq!(reader.join().unwrap(), Ok(String::new()));
    assert_eq!(os.write(slave, b"x"), Err(Errno::EIO));
}

#[test]
fn each_key_comes_with_its_pause() {
    let os = Os::new(OsConfig::default()).unwrap();
    let (master, path) = open(&os);
    let slave = os.open(&path, O_RDWR, 0).unwrap();
    let mut settings = [0; settings::SIZE];
    os.ioctl(slave, TCGETS, 0, &mut settings).unwrap();
    // No lines, and a read without bytes ends after 0.1 s.
    settings[12..16].fill(0);
    (settings[17 + VMIN], settings[17 + VTIME]) = (0, 1);
    os.ioctl(slave, TCSETS, 0, &mut settings.clone()).unwrap();
    let begin = Instant::now();
    assert_eq!(read(&os, slave).unwrap(), "");
    assert!(begin.elapsed() >= Duration::from_millis(100));
    (settings[17 + VMIN], settings[17 + VTIME]) = (5, 1);
    os.ioctl(slave, TCSETSW, 0, &mut settings.clone()).unwrap();
    os.write(master, b"abc").unwrap();
    assert_eq!(read(&os, slave).unwrap(), "abc");
    os.write(master, b"\x03").unwrap();
    assert_eq!(read(&os, slave).unwrap(), "\x03");
}

#[test]
fn signals_reach_the_group_in_front() {
    let app = Os::new(OsConfig::default()).unwrap();
    let (master, path) = open(&app);
    assert_eq!(app.open("/dev/tty", O_RDWR, 0), Err(Errno::ENXIO));
    let (shell, end) = app.fork();
    shell.close(master).unwrap();
    shell.setsid().unwrap();
    let tty = shell.open(&path, O_RDWR, 0).unwrap();
    let front = |os: &Os, tty| {
        let mut group = [0; 4];
        os.ioctl(tty, TIOCGPGRP, 0, &mut group).map(|_| i32::from_le_bytes(group))
    };
    assert_eq!(front(&shell, tty), Ok(shell.getpid()));
    assert!(shell.open("/dev/tty", O_RDWR, 0).is_ok());
    let (command, command_end) = shell.fork();
    let group = command.getpid();
    shell.setpgid(group, group).unwrap();
    assert_eq!(shell.ioctl(tty, TIOCSPGRP, 0, &mut group.to_le_bytes()), Ok(0));
    assert_eq!(shell.ioctl(tty, TIOCSPGRP, 0, &mut app.getppid().to_le_bytes()), Err(Errno::EPERM));
    // What is typed belongs to the group in front, and the side of the screen is never behind.
    app.write(master, b"x\r").unwrap();
    assert_eq!((shell.is_behind(tty), command.is_behind(tty), app.is_behind(master)), (true, false, false));
    assert_eq!(read(&shell, tty), Err(Errno::EIO));
    assert_eq!(read(&command, tty).unwrap(), "x\n");
    let heard = Arc::new(Mutex::new(vec![]));
    for (end, name) in [(&end, "shell"), (&command_end, "command")] {
        let heard = heard.clone();
        end.on_signal(Box::new(move |signal| heard.lock().push((name, signal))));
    }
    app.write(master, b"\x03").unwrap();
    app.ioctl(master, TIOCSWINSZ, 0, &mut [1; 8]).unwrap();
    assert_eq!(std::mem::take(&mut *heard.lock()), [("command", 2), ("command", 28)]);
    // The screen goes: the shell hears it, and so does its command.
    app.close(master).unwrap();
    assert_eq!(*heard.lock(), [("shell", 1), ("shell", 18), ("command", 1), ("command", 18)]);
}

/// An app closes its screen while a shell is there. Afterwards nobody has the kernel of the app or that of the shell.
#[test]
fn a_screen_that_goes_keeps_nobody() {
    let app = Os::new(OsConfig::default()).unwrap();
    let before = Arc::strong_count(&app);
    let (master, path) = open(&app);
    let (shell, end) = app.fork();
    shell.setsid().unwrap();
    shell.open(&path, O_RDWR, 0).unwrap();
    // As the start of a program does it.
    shell.close(master).unwrap();
    let (heard, kernel) = (Arc::new(Mutex::new(vec![])), shell.clone());
    let list = heard.clone();
    end.on_signal(Box::new(move |signal| {
        list.lock().push(signal);
        kernel.stop_threads();
    }));
    assert_eq!(Arc::strong_count(&app), before);
    app.close(master).unwrap();
    assert_eq!(*heard.lock(), [SIGHUP, SIGCONT]);
    assert_eq!(Arc::strong_count(&app), before);
    end.tell(0);
    let last = Arc::downgrade(&shell);
    drop(shell);
    assert_eq!(last.strong_count(), 0);
    assert!(app.wait_child(-1, 0).unwrap().is_some());
}
