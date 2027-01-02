//! The clock of a phone that is not that of the computer.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bareapk_os::abi::{
    CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_REALTIME, O_CREAT, O_RDONLY, O_RDWR, TFD_TIMER_ABSTIME,
};
use bareapk_os::{Child, Fd, Given, GivenFile, NANOS, Os, PhoneClock, Time};
use common::{APP, config};

const DAY: i64 = 86_400;

fn with(clock: PhoneClock, test: impl FnOnce(&Arc<Os>)) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bareapk-os-clock-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = config(&dir);
    config.clock = clock;
    // An app may not read `/proc/stat`.
    config.identity.uid = 0;
    test(&Os::new(config).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

fn phone(offset_ms: i64, started_at_ms: Option<i64>) -> PhoneClock {
    PhoneClock { offset_ms, started_at_ms, settled: None }
}

/// Seconds of the clock of the computer.
fn computer() -> i64 {
    UNIX_EPOCH.elapsed().unwrap().as_secs() as i64
}

fn seconds(os: &Os, clock: i32) -> i64 {
    os.clock_gettime(clock).unwrap() / NANOS
}

fn near(a: i64, b: i64) -> bool {
    (a - b).abs() <= 2
}

fn read(os: &Os, path: &str) -> String {
    let fd = os.open(path, O_RDONLY, 0).unwrap();
    let mut text = vec![0; 8192];
    let n = os.read(fd, &mut text).unwrap();
    os.close(fd).unwrap();
    String::from_utf8_lossy(&text[..n]).into_owned()
}

fn write(os: &Os, path: &str) -> Fd {
    let fd = os.open(path, O_RDWR | O_CREAT, 0o600).unwrap();
    os.write(fd, b"text").unwrap();
    fd
}

#[test]
fn a_phone_without_a_clock_has_that_of_the_computer() {
    with(PhoneClock::default(), |os| {
        assert!(near(seconds(os, CLOCK_REALTIME), computer()));
        assert!(os.opens_clock() && os.runs_since().is_none());
        assert_eq!(os.clock_offset(), 0);
    });
}

#[test]
fn everybody_sees_the_time_of_the_phone() {
    with(phone(-400 * DAY * 1000, None), |os| {
        let now = || computer() - 400 * DAY;
        assert!(near(seconds(os, CLOCK_REALTIME), now()) && near(os.wall().sec, now()));
        assert!(near(os.wall_millis() / 1000, now()));
        let fd = write(os, &format!("{APP}/file"));
        assert!(near(os.fstat(fd).unwrap().mtime.sec, now()));
        os.close(fd).unwrap();
        for path in [format!("{APP}/file"), "/proc/stat".into(), "/data/misc".into()] {
            let stat = os.stat(&path).unwrap();
            assert!(near(stat.mtime.sec, now()) && near(stat.ctime.sec, now()), "{path}: {stat:?}");
        }
        // The makers have given the system its date, and no clock moves that.
        assert_eq!(os.stat("/system").unwrap().mtime, Time { sec: 1_230_768_000, nsec: 0 });
        // The boot of the phone is as long ago as that of the computer.
        let boot: i64 =
            read(os, "/proc/stat").split_once("btime ").unwrap().1.lines().next().unwrap().parse().unwrap();
        assert!(near(boot, now() - seconds(os, CLOCK_BOOTTIME)));
        assert!(!os.opens_clock() && !os.has_clock_readers());
    });
}

#[test]
fn an_app_sets_times_by_the_clock_of_the_phone() {
    with(phone(50 * DAY * 1000, None), |os| {
        let path = format!("{APP}/file");
        let fd = write(os, &path);
        let at = |sec| Some(Time { sec, nsec: 5_000_000 });
        os.utimensat(-100, &path, at(1_000), at(2_000), 0).unwrap();
        let stat = os.stat(&path).unwrap();
        assert_eq!((stat.atime.sec, stat.mtime.sec, stat.mtime.nsec), (1_000, 2_000, 5_000_000));
        os.futimens(fd, None, at(1_700_000_000)).unwrap();
        assert_eq!(os.fstat(fd).unwrap().mtime.sec, 1_700_000_000);
        os.close(fd).unwrap();
        // A file that the phone has from its start has its own time already.
        let file = |path: &str| GivenFile {
            path: path.into(),
            what: Given::Bytes(b"photo".to_vec()),
            mode: None,
            modified: Some(Time { sec: 1_600_000_000, nsec: 0 }),
        };
        os.set_given_files(&[file("/sdcard/one.jpg")]).unwrap();
        assert_eq!(os.stat("/sdcard/one.jpg").unwrap().mtime.sec, 1_600_000_000);
        os.set_clock_offset(0);
        assert_eq!(os.stat("/sdcard/one.jpg").unwrap().mtime.sec, 1_600_000_000);
    });
}

#[test]
fn a_phone_can_run_for_years() {
    let days = 4000;
    with(phone(0, Some((computer() - days * DAY) * 1000)), |os| {
        let stat = read(os, "/proc/stat");
        let idle: i64 = stat.split_once("cpu0 ").unwrap().1.split(' ').nth(3).unwrap().parse().unwrap();
        assert!(near(idle / 100, days * DAY), "{stat}");
        let line = read(os, "/proc/self/stat");
        let begun: i64 =
            line.rsplit_once(')').unwrap().1.split_whitespace().nth(19).unwrap().parse().unwrap();
        assert!(near(begun / 100, days * DAY), "{line}");
    });
}

#[test]
fn a_phone_runs_since_somebody_has_switched_it_on() {
    let started = (computer() - 5 * DAY) * 1000;
    with(phone(0, Some(started)), |os| {
        assert!(near(seconds(os, CLOCK_BOOTTIME), 5 * DAY) && near(seconds(os, CLOCK_MONOTONIC), 5 * DAY));
        assert!(near(os.monotonic_nanos() / NANOS, 5 * DAY) && near(os.sysinfo().uptime, 5 * DAY));
        let up: f64 = read(os, "/proc/uptime").split(' ').next().unwrap().parse().unwrap();
        assert!(near(up as i64, 5 * DAY));
        assert!(read(os, "/proc/stat").contains("btime "));
        let boot: i64 =
            read(os, "/proc/stat").split_once("btime ").unwrap().1.lines().next().unwrap().parse().unwrap();
        assert!(near(boot, started / 1000));
        // The process itself is young.
        let line = read(os, "/proc/self/stat");
        let begun: i64 =
            line.rsplit_once(')').unwrap().1.split_whitespace().nth(19).unwrap().parse().unwrap();
        assert!(near(begun / 100, 5 * DAY), "{line}");
        assert!(os.runs_since().is_some() && !os.opens_clock());
        // Somebody sets the clock. The phone runs as long as before.
        os.set_clock_offset(7 * DAY * 1000);
        assert!(near(seconds(os, CLOCK_BOOTTIME), 5 * DAY));
        assert!(near(seconds(os, CLOCK_REALTIME), computer() + 7 * DAY));
    });
}

#[test]
fn all_processes_of_a_phone_have_one_clock() {
    let started = (computer() - DAY) * 1000;
    with(phone(3_600_000, Some(started)), |os| {
        let (other, _end) = os.child(Child { folder: "/".into(), ..Child::default() }).unwrap();
        for offset in [3600, 30 * DAY, -30 * DAY] {
            os.set_clock_offset(offset * 1000);
            assert!(near(seconds(&other, CLOCK_REALTIME), computer() + offset));
        }
        for clock in [CLOCK_MONOTONIC, CLOCK_BOOTTIME] {
            let (a, b) = (os.clock_gettime(clock).unwrap(), other.clock_gettime(clock).unwrap());
            assert!((a..a + NANOS).contains(&b), "{clock}: {a} {b}");
        }
    });
}

/// So close are the clocks of two programs on every system, in nanoseconds. On Linux they are the same.
const CLOSE: i64 = if cfg!(target_os = "linux") { 0 } else { 10_000 };

/// The app starts again in the same session, as a process with a kernel of its own, after somebody has set the clock.
#[test]
fn a_later_process_goes_on_with_the_start_of_the_phone() {
    let started = (computer() - 5 * DAY) * 1000;
    for first in [phone(3_600_000, Some(started)), phone(0, None)] {
        with(first, |os| {
            os.set_clock_offset(7_200_000);
            let later = PhoneClock { settled: Some(os.start()), ..phone(7_200_000, first.started_at_ms) };
            with(later, |later| {
                for clock in [CLOCK_MONOTONIC, CLOCK_BOOTTIME, CLOCK_REALTIME] {
                    let (a, b) = (os.clock_gettime(clock).unwrap(), later.clock_gettime(clock).unwrap());
                    // Windows and macOS have no clock that two programs read alike to the nanosecond.
                    assert!((a - CLOSE..a + NANOS).contains(&b), "{clock}: {a} {b}");
                }
                assert!((os.started_at() - later.started_at()).abs() < NANOS);
                assert_eq!(os.runs_since().is_some(), later.runs_since().is_some());
            });
        });
    }
    // The boot moves with the clock, as in the kernel: one hour more than at the start.
    with(phone(3_600_000, Some(started)), |os| {
        assert_eq!(os.started_at(), started * 1_000_000);
        os.set_clock_offset(7_200_000);
        assert_eq!(os.started_at(), (started + 3_600_000) * 1_000_000);
        assert!(read(os, "/proc/stat").contains(&format!("btime {}\n", started / 1000 + 3600)));
    });
}

#[test]
fn who_waits_waits_as_long_as_before() {
    let clock = phone(90 * DAY * 1000, Some((computer() + DAY) * 1000));
    with(clock, |os| {
        let wait = 60_000_000;
        for (clock, is_absolute) in [CLOCK_REALTIME, CLOCK_MONOTONIC, CLOCK_BOOTTIME]
            .into_iter()
            .flat_map(|c| [(c, false), (c, true)])
        {
            let begun = Instant::now();
            let until = if is_absolute { os.clock_gettime(clock).unwrap() + wait } else { wait };
            os.clock_nanosleep(clock, is_absolute, until).unwrap();
            let passed = begun.elapsed();
            assert!(
                passed >= Duration::from_millis(59) && passed < Duration::from_secs(20),
                "{clock}: {passed:?}"
            );
        }
        for clock in [CLOCK_REALTIME, CLOCK_MONOTONIC] {
            let fd = os.timerfd_create(clock, 0).unwrap();
            let (begun, until) = (Instant::now(), os.clock_gettime(clock).unwrap() + wait);
            os.timerfd_settime(fd, TFD_TIMER_ABSTIME, until, 0).unwrap();
            // Somebody sets the clock meanwhile, and the timer does not care.
            os.set_clock_offset(0);
            os.read(fd, &mut [0; 8]).unwrap();
            assert!(
                begun.elapsed() >= Duration::from_millis(59) && begun.elapsed() < Duration::from_secs(20)
            );
            os.set_clock_offset(90 * DAY * 1000);
            os.close(fd).unwrap();
        }
    });
}

/// Reading the time is a hot path of many games. Run it with `--release --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn what_a_look_at_the_clock_costs() {
    const COUNT: u32 = 5_000_000;
    let cost = |name: &str, look: &dyn Fn() -> i64| {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let begun = Instant::now();
            let sum = (0..COUNT).fold(0i64, |sum, _| sum.wrapping_add(std::hint::black_box(look())));
            std::hint::black_box(sum);
            best = best.min(begun.elapsed().as_secs_f64() * 1e9 / f64::from(COUNT));
        }
        println!("{name}: {best:.1} ns");
    };
    cost("the clock of the computer", &|| Time::now().as_nanos());
    for (name, clock) in
        [("without a phone", PhoneClock::default()), ("with a clock of its own", phone(5, Some(0)))]
    {
        with(clock, |os| {
            cost(&format!("{name}, wall"), &|| os.wall().as_nanos());
            cost(&format!("{name}, CLOCK_REALTIME"), &|| os.clock_gettime(CLOCK_REALTIME).unwrap());
            cost(&format!("{name}, CLOCK_MONOTONIC"), &|| os.monotonic_nanos());
            cost(&format!("{name}, CLOCK_BOOTTIME"), &|| os.clock_gettime(CLOCK_BOOTTIME).unwrap());
        });
    }
}
