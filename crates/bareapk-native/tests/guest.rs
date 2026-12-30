//! The C library of the platform as a guest: start, calls, threads, faults.

#[path = "common/session.rs"]
mod session;

use std::sync::{Arc, Mutex};

use bareapk_native::{Abi, Exit, Start, user};
use bareapk_os::NetworkPolicy;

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
    [Abi::Arm64, Abi::X86_64].into_iter().for_each(crash);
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
fn names_and_the_log_reach_the_host() {
    [Abi::Arm64, Abi::X86_64].into_iter().for_each(names);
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
    let write = s.main.system_symbol("liblog.so", "__android_log_write").unwrap();
    let (tag, text) = (c"Example", c"a line from guest code");
    let r = s.main.call(write, &[5, tag.as_ptr() as u64, text.as_ptr() as u64]).unwrap();
    assert!(r as i32 > 0, "{}", r as i32);
    assert_eq!(*lines.lock().unwrap(), [(5, "Example: a line from guest code".to_owned())]);

    s.os.set_network_policy(NetworkPolicy::Host);
    let look_up = s.main.system_symbol("libc.so", "getaddrinfo").unwrap();
    let mut out = Box::new(0u64);
    for (host, code) in [(c"127.0.0.1", 0), (c"localhost", 0), (c"no.such.name.invalid", 7)] {
        let at = &raw mut *out as u64;
        let r = s.main.call(look_up, &[host.as_ptr() as u64, c"80".as_ptr() as u64, 0, at]).unwrap();
        assert_eq!(r as i32, code, "{host:?}");
        if code == 0 {
            // `addrinfo` begins with flags, family, type and protocol. The address is behind the length and the name.
            let [_, family, _, _]: [i32; 4] = user::read(*out).unwrap();
            assert!(family == 2 || family == 10, "{family}");
            let address: u64 = user::read(*out + 32).unwrap();
            let [_, _, high, low]: [u8; 4] = user::read(address).unwrap();
            assert_eq!([high, low], [0, 80]);
        }
    }
    assert_eq!(s.process.missing(), vec![]);
}
