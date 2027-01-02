//! Uses a device without an app through the `adb` program of the Android SDK.

#[path = "../../bareapk-shell/tests/plain/mod.rs"]
mod plain;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bareapk_adb::{Keys, Server};
use bareapk_os::SockAddr;
use bareapk_os::abi::{AF_INET, AF_UNIX, SOCK_STREAM};
use bareapk_shell::Device;
use plain::Plain;

const ANY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

/// The program of the SDK, when this computer has it.
fn program() -> Option<PathBuf> {
    let name = format!("platform-tools/adb{}", std::env::consts::EXE_SUFFIX);
    let found = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|sdk| Path::new(&sdk).join(&name))
        .find(|file| file.is_file());
    if found.is_none() {
        println!("skipped: ANDROID_HOME names no SDK with adb");
    }
    found
}

/// An `adb` server of its own, with its own key, so that the one of the user is left alone.
struct Client {
    program: PathBuf,
    home: tempfile::TempDir,
    port: u16,
    serial: String,
}

/// A port for the server of `adb`. It is below those that a system chooses, because it is free until `adb` takes it: the system could
/// give a chosen one to the device of the test, and `adb` would wait for an answer of its server there.
fn free_port() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let own = std::process::id().wrapping_mul(10);
    let mut all = (0..10_000)
        .map(|_| 20_000 + (own.wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed)) % 10_000) as u16);
    all.find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok()).expect("a port is free")
}

impl Client {
    fn new(program: PathBuf) -> Client {
        let port = free_port();
        let home = tempfile::tempdir().unwrap();
        let client = Client { program, home, port, serial: String::new() };
        std::fs::create_dir(client.home.path().join(".android")).unwrap();
        let key = client.key();
        assert!(client.command(&["keygen", key.to_str().unwrap()]).status().unwrap().success());
        client
    }

    fn key(&self) -> PathBuf {
        self.home.path().join(".android").join("adbkey")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["-P", &self.port.to_string()])
            .args(arguments)
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("ANDROID_USER_HOME", self.home.path().join(".android"))
            .env("ADB_VENDOR_KEYS", self.key())
            .env("ADB_MDNS_AUTO_CONNECT", "0")
            .env_remove("ANDROID_SERIAL");
        command
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let all = [&["-s", &self.serial], arguments].concat();
        self.command(&all).stdin(Stdio::null()).output().unwrap()
    }

    /// Output of a command that must end well.
    fn text(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace('\r', "");
        assert!(output.status.success(), "{arguments:?}: {}{}", text(&output.stdout), text(&output.stderr));
        text(&output.stdout)
    }

    fn connect(&mut self, server: &Server) -> String {
        self.serial = server.address().to_string();
        let output = self.command(&["connect", &self.serial]).stdin(Stdio::null()).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.command(&["kill-server"]).output();
    }
}

fn start() -> Option<(Client, Server, Arc<Plain>)> {
    let mut client = Client::new(program()?);
    let device = Plain::new(None);
    let keys = Keys::default().with_file(client.key().with_extension("pub"));
    let server = Server::start(ANY, keys, device.clone()).unwrap();
    let said = client.connect(&server);
    assert!(said.starts_with("connected to"), "{said}");
    Some((client, server, device))
}

#[test]
fn a_shell_has_streams_and_exit_codes() {
    let Some((client, _server, _)) = start() else { return };
    assert_eq!(client.text(&["get-state"]), "device\n");
    let output = client.run(&["shell", "echo out; echo err >&2; exit 7"]);
    // The program for Windows writes the line ends of its system.
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace('\r', "");
    assert_eq!((text(&output.stdout), text(&output.stderr)), ("out\n".into(), "err\n".into()));
    assert_eq!(output.status.code(), Some(7));
    let mut cat = client.command(&["-s", &client.serial, "shell", "wc -c"]);
    let mut cat = cat.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    cat.stdin.take().unwrap().write_all(&[b'x'; 300_000]).unwrap();
    assert_eq!(String::from_utf8_lossy(&cat.wait_with_output().unwrap().stdout).trim(), "300000");
    // More than one message, and more than the other side takes at once.
    let bytes = client.run(&["exec-out", "head -c 5000000 /dev/zero"]).stdout;
    assert!(bytes.len() == 5_000_000 && bytes.iter().all(|&byte| byte == 0), "{} bytes", bytes.len());
    assert!(client.text(&["shell", "-t", "-t", "echo a"]).contains("a\n"));
    assert_eq!(client.text(&["shell", "id -u"]), "2000\n");
}

#[test]
fn a_command_ends_after_its_client() {
    let Some((client, _server, device)) = start() else { return };
    let size = |path: &str| device.os().stat(path).ok().map(|stat| stat.size);
    let wait_for = |path: &str| {
        let start = Instant::now();
        while size(path).is_none_or(|size| size == 0) {
            assert!(start.elapsed() < Duration::from_secs(20), "nobody has written {path}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    // The command reads and writes nothing, so only the end of the connection can stop it.
    let line = "echo 1 > /tmp/begun; sleep 3; echo 1 > /tmp/late";
    let mut command = client.command(&["-s", &client.serial, "exec-out", line]).spawn().unwrap();
    wait_for("/tmp/begun");
    command.kill().unwrap();
    command.wait().unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(size("/tmp/late"), None);
    // One that still reads gets all that the client has sent before it went.
    let line = "sleep 0.5; cat > /tmp/large; echo 1 > /tmp/done";
    let mut command = client.command(&["-s", &client.serial, "exec-in", line]);
    let mut command = command.stdin(Stdio::piped()).spawn().unwrap();
    command.stdin.take().unwrap().write_all(&vec![b'x'; 3_000_000]).unwrap();
    assert!(command.wait().unwrap().success());
    wait_for("/tmp/done");
    assert_eq!(size("/tmp/large"), Some(3_000_000));
}

#[test]
fn files_go_both_ways() {
    let Some((client, _server, device)) = start() else { return };
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    let bytes: Vec<u8> = (0..3_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    std::fs::write(path("large ü"), &bytes).unwrap();
    client.text(&["push", &path("large ü"), "/tmp/new/folder/large ü"]);
    client.text(&["pull", "/tmp/new/folder/large ü", &path("back")]);
    assert!(std::fs::read(path("back")).unwrap() == bytes);
    std::fs::create_dir_all(path("tree/deep/empty")).unwrap();
    for (name, text) in [("tree/a", "1"), ("tree/deep/b", "22"), ("tree/none", "")] {
        std::fs::write(path(name), text).unwrap();
    }
    client.text(&["push", &path("tree"), "/tmp"]);
    assert_eq!(
        client.text(&["shell", "cd /tmp/tree; find . -type f | sort; cat deep/b"]),
        "./a\n./deep/b\n./none\n22"
    );
    client.text(&["pull", "/tmp/tree", &path("copy")]);
    assert_eq!(std::fs::read_to_string(path("copy/deep/b")).unwrap(), "22");
    let list = client.text(&["ls", "/tmp/tree"]);
    assert!(list.contains(" a\n") && list.contains(" deep\n"), "{list}");
    assert!(!client.run(&["pull", "/tmp/missing", &path("x")]).status.success());
    let refused = client.run(&["push", &path("back"), "/proc/version"]);
    assert!(!refused.status.success(), "{refused:?}");
    // Tools of tests keep their programs here, where the app cannot write.
    client.text(&["push", &path("back"), "/data/local/tmp/tool"]);
    client.text(&["shell", "chmod 755 /data/local/tmp/tool; echo x > /data/local/tmp/note"]);
    let stat = device.os().stat("/data/local/tmp/tool").unwrap();
    assert_eq!((stat.uid, stat.mode & 0o777), (2000, 0o755));
    // The connection still works after a failure.
    assert_eq!(client.text(&["shell", "echo", "fine"]), "fine\n");
    assert!(device.os().stat("/tmp/tree/a").unwrap().mtime.sec > 1_600_000_000);
}

#[test]
fn ports_lead_in_and_out() {
    let Some((client, _server, device)) = start() else { return };
    let os = device.os().clone();
    // A program on the device that sends back what comes.
    let socket = os.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    os.bind(socket, &SocketAddr::from((Ipv4Addr::LOCALHOST, 7100)).into()).unwrap();
    os.listen(socket, 4).unwrap();
    let kernel = os.clone();
    std::thread::spawn(move || {
        let (peer, _) = kernel.accept(socket, 0).unwrap();
        let mut block = [0; 4096];
        while let Ok(count @ 1..) = kernel.read(peer, &mut block) {
            kernel.write(peer, &block[..count]).unwrap();
        }
        kernel.close(peer).unwrap();
    });
    // The daemon of a phone does not need the permission of the app.
    os.forbid_internet(true);
    let port = client.text(&["forward", "tcp:0", "tcp:7100"]).trim().parse::<u16>().unwrap();
    let mut out = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    out.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    out.write_all(b"round trip").unwrap();
    let mut back = [0; 10];
    out.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"round trip");
    drop(out);

    let host = TcpListener::bind(ANY).unwrap();
    let to = format!("tcp:{}", host.local_addr().unwrap().port());
    client.text(&["reverse", "tcp:8081", &to]);
    assert!(client.text(&["reverse", "--list"]).contains(&format!("tcp:8081 {to}")));
    os.forbid_internet(false);
    std::thread::spawn(move || host.accept().unwrap().0.write_all(b"from the computer").unwrap());
    let socket = os.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    os.connect(socket, &SocketAddr::from((Ipv4Addr::LOCALHOST, 8081)).into()).unwrap();
    let mut all: Vec<u8> = Vec::new();
    let mut block = [0; 64];
    while let Ok(count @ 1..) = os.read(socket, &mut block) {
        all.extend(&block[..count]);
    }
    assert_eq!(all, b"from the computer");
    client.text(&["reverse", "--remove", "tcp:8081"]);
    assert!(!client.run(&["reverse", "--remove", "tcp:8081"]).status.success());
    // The port is free again.
    client.text(&["reverse", "tcp:8081", &to]);
}

#[test]
fn connections_keep_their_order() {
    /// More than the threads of a busy computer can have by chance.
    const COUNT: u8 = 40;
    let Some((client, _server, device)) = start() else { return };
    let os = device.os().clone();
    let in_order: Vec<u8> = (0..COUNT).collect();

    let host = TcpListener::bind(ANY).unwrap();
    let to = format!("tcp:{}", host.local_addr().unwrap().port());
    client.text(&["reverse", "localabstract:outside", &to]);
    for n in 0..COUNT {
        let socket = os.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
        os.connect(socket, &SockAddr::unix_abstract("outside")).unwrap();
        os.write(socket, &[n]).unwrap();
    }
    let first = |mut peer: TcpStream| {
        let mut byte = [0];
        peer.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        peer.read_exact(&mut byte).unwrap();
        byte[0]
    };
    let came: Vec<u8> = (0..COUNT).map(|_| first(host.accept().unwrap().0)).collect();
    assert_eq!(came, in_order, "from the device");

    let socket = os.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
    os.bind(socket, &SockAddr::unix_abstract("inside")).unwrap();
    os.listen(socket, COUNT.into()).unwrap();
    let port = client.text(&["forward", "tcp:0", "localabstract:inside"]).trim().parse::<u16>().unwrap();
    let connect = |n| {
        let mut peer = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        peer.write_all(&[n]).unwrap();
        peer
    };
    let _open: Vec<TcpStream> = (0..COUNT).map(connect).collect();
    let first = |_| {
        let (peer, _) = os.accept(socket, 0).unwrap();
        let mut byte = [0];
        assert_eq!(os.read(peer, &mut byte).unwrap(), 1);
        byte[0]
    };
    let came: Vec<u8> = (0..COUNT).map(first).collect();
    assert_eq!(came, in_order, "from the computer");
}

#[test]
fn a_debugger_finds_the_process() {
    let Some((client, _server, _)) = start() else { return };
    assert_eq!(client.text(&["jdwp"]), "4321\n");
    let port = client.text(&["forward", "tcp:0", "jdwp:4321"]).trim().parse::<u16>().unwrap();
    let mut debugger = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    debugger.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    debugger.write_all(b"JDWP-Handshake").unwrap();
    let mut back = [0; 14];
    debugger.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"JDWP-Handshake");
    // Nobody has this process.
    let port = client.text(&["forward", "tcp:0", "jdwp:1"]).trim().parse::<u16>().unwrap();
    let mut other = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    other.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    assert!(matches!(other.read(&mut back), Ok(0) | Err(_)));
}

#[test]
fn root_comes_and_goes() {
    let Some((client, _server, _)) = start() else { return };
    assert_eq!(client.text(&["root"]), "restarting adbd as root\n");
    client.text(&["wait-for-device"]);
    assert_eq!(client.text(&["shell", "id -u"]), "0\n");
    assert_eq!(client.text(&["root"]), "adbd is already running as root\n");
    client.text(&["unroot"]);
    client.text(&["wait-for-device"]);
    assert_eq!(client.text(&["shell", "id -u"]), "2000\n");
}

#[test]
fn a_foreign_key_stays_outside() {
    let Some(program) = program() else { return };
    let (mut client, other) = (Client::new(program.clone()), Client::new(program));
    let keys = Keys::default().with_file(other.key().with_extension("pub"));
    let device = Plain::new(None);
    let server = Server::start(ANY, keys, device.clone()).unwrap();
    client.connect(&server);
    let list = client.command(&["devices"]).output().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("unauthorized"), "{list:?}");
    assert!(!client.run(&["shell", "id"]).status.success());
    assert_eq!(device.clients.load(Ordering::Relaxed), 0);
}

#[test]
fn the_device_knows_its_clients() {
    let Some((client, _server, device)) = start() else { return };
    client.text(&["shell", "true"]);
    assert_eq!(device.clients.load(Ordering::Relaxed), 1);
    client.command(&["disconnect", &client.serial]).output().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while device.clients.load(Ordering::Relaxed) > 0 {
        assert!(Instant::now() < end, "the device still has a client");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A device at the first free pair of ports where `adb` looks for emulators, with its name.
fn emulator(client: &Client, secret: &Path) -> (Server, Arc<Plain>, String) {
    let keys = Keys::default().with_file(client.key().with_extension("pub")).with_console_file(secret);
    for port in (5555..=5585).rev().step_by(2) {
        let is_free = TcpListener::bind((Ipv4Addr::LOCALHOST, port - 1)).is_ok();
        let device = Plain::new(None);
        let address = (Ipv4Addr::LOCALHOST, port).into();
        if is_free && let Ok(server) = Server::start(address, keys.clone(), device.clone()) {
            return (server, device, bareapk_adb::emulator_name(port).unwrap());
        }
    }
    panic!("all ports of emulators are in use");
}

#[test]
fn adb_finds_an_emulator_and_uses_its_console() {
    let Some(program) = program() else { return };
    let mut client = Client::new(program);
    let secret = client.home.path().join(".emulator_console_auth_token");
    if cfg!(windows) {
        // There `adb` takes the folder of the user from the system, and an empty file needs no secret.
        std::fs::write(&secret, "").unwrap();
    }
    let (_server, device, name) = emulator(&client, &secret);
    client.serial = name;
    client.text(&["wait-for-device"]);
    assert_eq!(client.text(&["shell", "echo here"]), "here\n");
    client.text(&["emu", "sensor", "set", "acceleration", "1:-2.5:9"]);
    client.text(&["emu", "geo", "fix", "19.5", "41.25"]);
    let asked = device.asked.lock();
    let has = |wanted: &str| asked.iter().any(|request| format!("{request:?}") == wanted);
    assert!(has("SetAcceleration { x: 1.0, y: -2.5, z: 9.0 }"), "{asked:?}");
    assert!(
        has("SetLocation { latitude: 41.25, longitude: 19.5, altitude: 0.0, accuracy: 5.0 }"),
        "{asked:?}"
    );
}

#[test]
fn a_console_wants_the_secret_first() {
    let Some(program) = program() else { return };
    let client = Client::new(program);
    let secret = client.home.path().join("secret");
    let (server, device, _) = emulator(&client, &secret);
    let mut console =
        TcpStream::connect((Ipv4Addr::LOCALHOST, server.address().port() - 1)).map(BufReader::new).unwrap();
    console.get_ref().set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut answer = |command: &str| {
        write!(console.get_ref(), "{command}").unwrap();
        let mut all = String::new();
        while !all.lines().any(|line| line == "OK" || line.starts_with("KO")) {
            assert!(console.read_line(&mut all).unwrap() > 0, "{all}");
        }
        all.replace('\r', "")
    };
    assert!(answer("").contains("Authentication required"));
    assert!(answer("sensor set acceleration 1:2:3\n").starts_with("KO: authentication required"));
    assert!(answer("auth nonsense\n").starts_with("KO: authentication token does not match"));
    assert!(device.asked.lock().is_empty());
    let text = std::fs::read_to_string(&secret).unwrap();
    assert!(answer(&format!("auth {text}\n")).ends_with("OK\n"));
    assert_eq!(answer("sensor get acceleration\n"), "acceleration = 0:0:9.80665\nOK\n");
    assert_eq!(answer("sensor set acceleration 1\\:2\\:3\n"), "OK\n");
    assert_eq!(answer("sensor set acceleration 1:2\n"), "KO: 3 numbers are necessary, not 2\n");
    assert!(answer("sensor set light 5\n").starts_with("KO: unknown sensor name: light"));
    assert!(answer("gsm call 1\n").starts_with("KO: unknown command"));
    assert_eq!(answer("avd name\n"), "com.example\nOK\n");
    assert_eq!(device.asked.lock().len(), 1);
}

#[test]
fn a_dropped_server_is_gone() {
    // Another program of the computer can take a port at once when it is free. It does not do so three times.
    let is_gone = (0..3).any(|_| {
        let Some((client, server, _)) = start() else { return true };
        let address = server.address();
        drop(server);
        TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err()
            && !client.run(&["shell", "id"]).status.success()
    });
    assert!(is_gone);
}
