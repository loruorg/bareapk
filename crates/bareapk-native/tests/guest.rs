//! The C library of the platform as a guest: start, calls, threads, faults.

#[path = "common/session.rs"]
mod session;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_native::{Abi, Exit, Start, user};
use bareapk_os::NetworkPolicy;
use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_EXEC, PROT_READ, PROT_WRITE};

#[test]
fn the_c_library_starts_and_can_be_called() {
    [Abi::Arm64, Abi::X86_64].into_iter().for_each(calls);
}

fn calls(abi: Abi) {
    let begin = std::time::Instant::now();
    let Some(mut s) = session::start(vec![], &Start { abi, ..Start::default() }) else { return };
    eprintln!("{abi:?} start: {:?}, {} system calls", begin.elapsed(), s.process.system_call_count());
    let mut call = |name: &str, args: &[u64]| {
        let f = s.main.system_symbol("libc.so", name).unwrap();
        s.main.call(f, args).unwrap()
    };
    let p = call("malloc", &[1000]);
    assert_ne!(p, 0);
    user::write_bytes(p, b"hello guest\0").unwrap();
    assert_eq!(call("strlen", &[p]), 11);
    let q = call("strdup", &[p]);
    assert_eq!(user::text(q).unwrap(), b"hello guest");
    assert_eq!(call("strcmp", &[p, q]) as i32, 0);
    user::write_bytes(p, b"%d %s %.3f\0").unwrap();
    let out = call("calloc", &[1, 100]);
    let f = s.main.system_symbol("libc.so", "snprintf").unwrap();
    let r = s
        .main
        .call_with(f, |w| {
            [out, 100, p, -42i64 as u64, q].iter().for_each(|a| w.integer(*a));
            w.double(3.25f64.to_bits());
        })
        .unwrap();
    assert_eq!(r.x[0], 21);
    assert_eq!(user::text(out).unwrap(), b"-42 hello guest 3.250");
    assert_eq!(s.process.missing(), vec![]);
}

#[test]
fn a_crash_is_reported_and_ends_the_session() {
    Abi::ALL.into_iter().for_each(crash);
}

fn crash(abi: Abi) {
    let Some(mut s) = session::start(vec![], &Start { abi, ..Start::default() }) else { return };
    let f = s.main.system_symbol("libc.so", "strlen").unwrap();
    let Err(Exit::Signal { number: 11, report }) = s.main.call(f, &[0x123]) else { panic!() };
    assert!(
        // It reads 16 bytes at 0x120, which some hosts do in parts.
        report.contains("fault addr 000000000000012"),
        "{report}"
    );
    assert!(report.contains("/libc.so"), "{report}");
    assert_eq!(s.process.exit_code(), Some(139));
}

#[test]
fn a_report_names_the_callers_in_32_bits() {
    let Some(mut s) = session::start(vec![], &Start { abi: Abi::Arm32, ..Start::default() }) else { return };
    let code: [u16; 14] = [
        0xb580, 0x466f, 0xf000, 0xf801, 0xbd80, // push {r7, lr}; mov r7, sp; bl 0xa; pop {r7, pc}
        0xb580, 0x466f, 0xf000, 0xf801, 0xbd80, // the same, with bl 0x14
        0xb580, 0x466f, 0x2020, 0x7800, // push {r7, lr}; mov r7, sp; movs r0, #32; ldrb r0, [r0]
    ];
    let all = PROT_READ | PROT_WRITE | PROT_EXEC;
    // SAFETY: a new mapping changes nothing that exists.
    let at = unsafe { s.os.mmap(0, 4096, all, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) }.unwrap() as u64;
    user::write_bytes(at, &code.map(u16::to_le_bytes).concat()).unwrap();
    let Err(Exit::Signal { number: 11, report }) = s.main.call::<u64>(at | 1, &[]) else { panic!() };
    for (number, place) in [(0, 0x1a), (1, 0x12), (2, 0x08)] {
        assert!(report.contains(&format!("#{number:02} pc {place:016x}")), "{report}");
    }
}

#[test]
fn names_and_the_log_reach_the_host() {
    Abi::ALL.into_iter().for_each(names);
}

fn names(abi: Abi) {
    let start = Start { abi, needed: vec!["liblog.so".into()], ..Start::default() };
    let Some(mut s) = session::start(vec![], &start) else { return };
    let lines = Arc::new(Mutex::new(vec![]));
    let to = lines.clone();
    s.os.set_log_sink(Box::new(move |l| {
        to.lock()
            .unwrap()
            .push((l.priority, String::from_utf8_lossy(&[l.tag, b": ", l.text].concat()).into_owned()));
    }));
    let text = |text: &str| s.process.lend_text(text).unwrap();
    let write = s.main.system_symbol("liblog.so", "__android_log_write").unwrap();
    let (tag, line) = (text("Example"), text("a line from guest code"));
    let r = s.main.call(write, &[5, tag.address(), line.address()]).unwrap();
    assert!(r as i32 > 0, "{abi:?}: {}", r as i32);
    assert_eq!(*lines.lock().unwrap(), [(5, "Example: a line from guest code".to_owned())], "{abi:?}");

    s.os.set_network_policy(NetworkPolicy::Host);
    let look_up = s.main.system_symbol("libc.so", "getaddrinfo").unwrap();
    let (out, port) = (s.process.lend(vec![0; 8]).unwrap(), text("80"));
    for (host, code) in [("127.0.0.1", 0), ("localhost", 0), ("no.such.name.invalid", 7)] {
        let name = text(host);
        let r = s.main.call(look_up, &[name.address(), port.address(), 0, out.address()]).unwrap();
        assert_eq!(r as i32, code, "{abi:?}: {host}");
        if code == 0 {
            // `addrinfo` begins with flags, family, type and protocol. The address is behind the length and the name.
            let found = s.main.read_address(out.address()).unwrap();
            let [_, family, _, _]: [i32; 4] = user::read(found).unwrap();
            assert!(family == 2 || family == 10, "{family}");
            let address = s.main.read_address(found + 16 + 2 * abi.word()).unwrap();
            let [_, _, high, low]: [u8; 4] = user::read(address).unwrap();
            assert_eq!([high, low], [0, 80]);
        }
    }
    assert_eq!(s.process.missing(), vec![]);
}

#[test]
fn a_loan_does_not_keep_its_process() {
    for abi in Abi::ALL {
        let Some(s) = session::start(vec![], &Start { abi, ..Start::default() }) else { continue };
        let holders = Arc::strong_count(&s.process);
        let loan = s.process.lend(vec![1, 2, 3]).unwrap();
        assert_eq!(loan.read().unwrap(), [1, 2, 3]);
        assert_eq!(Arc::strong_count(&s.process), holders, "{abi:?}");
    }
}

#[test]
fn translations_move_beside_threads() {
    if !cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        return;
    }
    [Abi::Arm64, Abi::Arm32].into_iter().for_each(moves);
}

/// Four threads work in the C library, while the translations that they run go to files and come back from there.
fn moves(abi: Abi) {
    const WANTED: usize = 20;
    let folder = std::env::temp_dir().join(format!("bareapk-moves-{}-{}", std::process::id(), abi.name()));
    let start = Start { abi, translate_all: true, code_folder: Some(folder.clone()), ..Start::default() };
    let Some(s) = session::start(vec![], &start) else { return };
    let (is_over, process) = (AtomicBool::new(false), &s.process);
    let work = |number: u64| {
        let mut thread = process.attach().unwrap();
        let print = thread.system_symbol("libc.so", "snprintf").unwrap();
        let read = thread.system_symbol("libc.so", "atoi").unwrap();
        let (out, form) = (process.lend(vec![0; 64]).unwrap(), process.lend_text("%d %s %x").unwrap());
        let mut rounds = 0u64;
        while !is_over.load(Ordering::Relaxed) {
            let n = number * 1_000_000 + rounds;
            let all = [out.address(), 64, form.address(), n, form.address(), n];
            thread.call::<u64>(print, &all).unwrap();
            assert_eq!(user::text(out.address()).unwrap(), format!("{n} %d %s %x {n:x}").as_bytes());
            assert_eq!(thread.call::<u64>(read, &[out.address()]).unwrap() as u32 as u64, n);
            rounds += 1;
            if rounds.is_multiple_of(16) {
                std::thread::sleep(Duration::from_micros(300));
            }
        }
        rounds
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (1..5).map(|number| scope.spawn(move || work(number))).collect();
        let (mut count, begin) = (0, Instant::now());
        while count < WANTED && begin.elapsed() < Duration::from_secs(30) {
            count += usize::from(process.move_translations());
            std::thread::sleep(Duration::from_millis(1));
        }
        is_over.store(true, Ordering::Relaxed);
        let rounds: Vec<u64> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        eprintln!("{abi:?}: {count} moves in {:?}, {rounds:?} rounds", begin.elapsed());
        assert_eq!(count, WANTED, "{abi:?}");
    });
    drop(s);
    std::fs::remove_dir_all(folder).unwrap();
}
