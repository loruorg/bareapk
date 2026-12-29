//! The C library of the platform as a guest: start, calls, threads, faults.

#[path = "common/session.rs"]
mod session;

use bareapk_native::{Exit, Start, user};

#[test]
fn the_c_library_starts_and_can_be_called() {
    let begin = std::time::Instant::now();
    let Some(mut s) = session::start(vec![], &Start::default()) else { return };
    eprintln!("start: {:?}, {} system calls", begin.elapsed(), s.process.system_call_count());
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
        .call_with(f, |c| {
            (c.x[0], c.x[1], c.x[2], c.x[3], c.x[4]) = (out, 100, p, -42i64 as u64, q);
            c.v[0] = 3.25f64.to_bits() as u128;
        })
        .unwrap();
    assert_eq!(r.x[0], 21);
    assert_eq!(user::text(out).unwrap(), b"-42 hello guest 3.250");
    assert_eq!(s.process.missing(), vec![]);
}

#[test]
fn a_crash_is_reported_and_ends_the_session() {
    let Some(mut s) = session::start(vec![], &Start::default()) else { return };
    let f = s.main.system_symbol("libc.so", "strlen").unwrap();
    let Err(Exit::Signal { number: 11, report }) = s.main.call(f, &[0x123]) else { panic!() };
    assert!(
        report.contains("fault addr 0000000000000120") || report.contains("fault addr 0000000000000123"),
        "{report}"
    );
    assert!(report.contains("/libc.so"), "{report}");
    assert_eq!(s.process.exit_code(), Some(139));
}
