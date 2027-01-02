//! Pipes, event counters, timers, poll, epoll and futex, with threads that wait.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bareapk_os::abi::*;
use bareapk_os::{Child, EpollEvent, Errno, Os, PollFd, deadline_after};
use common::{APP, session};

const MS: Duration = Duration::from_millis(1);

#[test]
fn pipes_block_and_end() {
    let s = session();
    let (r, w) = s.pipe2(0).unwrap();
    let os = s.os.clone();
    let writer = std::thread::spawn(move || {
        let big = vec![7u8; 300_000];
        assert_eq!(os.write(w, &big).unwrap(), big.len());
        os.close(w).unwrap();
    });
    let (mut sum, mut b) = (0, vec![0; 10_000]);
    loop {
        match s.read(r, &mut b).unwrap() {
            0 => break,
            n => sum += n,
        }
    }
    writer.join().unwrap();
    assert_eq!(sum, 300_000);
    let (r, w) = s.pipe2(O_NONBLOCK).unwrap();
    assert_eq!(s.read(r, &mut b), Err(Errno::EAGAIN));
    assert_eq!(s.write(w, &vec![0; 100_000]).unwrap(), 65536);
    assert_eq!(s.write(w, &[0]), Err(Errno::EAGAIN));
    let mut left = [0; 4];
    s.ioctl(r, FIONREAD, 0, &mut left).unwrap();
    assert_eq!(i32::from_le_bytes(left), 65536);
    s.close(r).unwrap();
    assert_eq!(s.write(w, &[0]), Err(Errno::EPIPE));
    assert_eq!(s.lseek(w, 0, SEEK_SET), Err(Errno::ESPIPE));
}

#[test]
fn a_fifo_connects_two_threads() {
    let s = session();
    let path = format!("{APP}/fifo");
    s.mkfifo(&path, 0o600).unwrap();
    assert_eq!(s.open(&path, O_WRONLY | O_NONBLOCK, 0), Err(Errno::ENXIO));
    let (os, p) = (s.os.clone(), path.clone());
    let t = std::thread::spawn(move || {
        let w = os.open(&p, O_WRONLY, 0).unwrap();
        os.write(w, b"through").unwrap();
        os.close(w).unwrap();
    });
    let r = s.open(&path, O_RDONLY, 0).unwrap();
    let mut b = [0; 16];
    assert_eq!(s.read(r, &mut b).unwrap(), 7);
    assert_eq!(s.read(r, &mut b).unwrap(), 0);
    t.join().unwrap();
}

#[test]
fn a_call_that_waits_can_be_interrupted() {
    let s = session();
    let (r, _w) = s.pipe2(0).unwrap();
    let os = s.os.clone();
    let t = std::thread::spawn(move || os.read(r, &mut [0; 4]));
    // On a computer with much other work the thread may not wait yet.
    while !t.is_finished() {
        s.interrupt_fd(r);
        std::thread::sleep(MS);
    }
    assert_eq!(t.join().unwrap(), Err(Errno::EINTR));
    let task = s.task();
    task.interrupt();
    assert_eq!(s.clock_nanosleep(CLOCK_MONOTONIC, false, 1_000_000_000).unwrap_err().0, Errno::EINTR);
    s.clock_nanosleep(CLOCK_MONOTONIC, false, 1_000_000).unwrap();
}

/// Loops of games that look for work and then sleep for zero must not keep a processor busy.
#[test]
fn a_sleep_of_zero_is_a_rest() {
    let s = session();
    let start = Instant::now();
    for _ in 0..200 {
        s.clock_nanosleep(CLOCK_MONOTONIC, false, 0).unwrap();
    }
    assert!(start.elapsed() >= Duration::from_micros(200 * 50), "{:?}", start.elapsed());
}

#[test]
fn event_counters() {
    let s = session();
    let e = s.eventfd(3, EFD_NONBLOCK).unwrap();
    let mut b = [0; 8];
    s.write(e, &5u64.to_le_bytes()).unwrap();
    s.read(e, &mut b).unwrap();
    assert_eq!(u64::from_le_bytes(b), 8);
    assert_eq!(s.read(e, &mut b), Err(Errno::EAGAIN));
    assert_eq!(s.write(e, &u64::MAX.to_le_bytes()), Err(Errno::EINVAL));
    assert_eq!(s.write(e, &[1]), Err(Errno::EINVAL));
    let e = s.eventfd(2, EFD_SEMAPHORE).unwrap();
    for _ in 0..2 {
        s.read(e, &mut b).unwrap();
        assert_eq!(u64::from_le_bytes(b), 1);
    }
}

#[test]
fn timers_end_on_time() {
    let s = session();
    let t = s.timerfd_create(CLOCK_MONOTONIC, 0).unwrap();
    let start = Instant::now();
    s.timerfd_settime(t, 0, 10_000_000, 5_000_000).unwrap();
    let ep = s.epoll_create(0).unwrap();
    s.epoll_ctl(ep, EPOLL_CTL_ADD, t, EpollEvent { events: POLLIN, data: 9 }).unwrap();
    let mut out = [EpollEvent::default(); 4];
    assert_eq!(s.epoll_wait(ep, &mut out, None).unwrap(), 1);
    assert!(start.elapsed() >= 10 * MS && start.elapsed() < 500 * MS);
    assert_eq!(out[0], EpollEvent { events: POLLIN, data: 9 });
    std::thread::sleep(12 * MS);
    let mut b = [0; 8];
    s.read(t, &mut b).unwrap();
    assert!(u64::from_le_bytes(b) >= 3);
    assert!(s.timerfd_gettime(t).unwrap().0 <= 5_000_000);
    s.timerfd_settime(t, 0, 0, 0).unwrap();
    assert_eq!(s.epoll_wait(ep, &mut out, Some(10 * MS)).unwrap(), 0);
    let now = s.clock_gettime(CLOCK_MONOTONIC).unwrap();
    s.timerfd_settime(t, TFD_TIMER_ABSTIME, now + 2_000_000, 0).unwrap();
    s.read(t, &mut b).unwrap();
    assert_eq!(u64::from_le_bytes(b), 1);
    assert!(s.clock_gettime(CLOCK_MONOTONIC).unwrap() >= now + 2_000_000);
}

#[test]
fn poll_looks_at_all_kinds() {
    let s = session();
    let (r, w) = s.pipe2(0).unwrap();
    let f = s.open(format!("{APP}/f"), O_CREAT | O_RDWR, 0o600).unwrap();
    let e = s.eventfd(0, 0).unwrap();
    let entry = |fd, events: u32| PollFd { fd, events: events as i16, revents: 0 };
    let mut p = [
        entry(r, POLLIN),
        entry(w, POLLOUT),
        entry(f, POLLIN | POLLOUT),
        entry(e, POLLIN),
        entry(99, 0),
        entry(-1, 1),
    ];
    assert_eq!(s.poll(&mut p, None).unwrap(), 3);
    assert_eq!(p.map(|p| p.revents as u32), [0, POLLOUT, POLLIN | POLLOUT, 0, POLLNVAL, 0]);
    let start = Instant::now();
    assert_eq!(s.poll(&mut p[..1], Some(15 * MS)).unwrap(), 0);
    assert!(start.elapsed() >= 15 * MS);
    let os = s.os.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(10 * MS);
        os.write(e, &1u64.to_le_bytes()).unwrap();
    });
    let mut p = [entry(r, POLLIN), entry(e, POLLIN)];
    assert_eq!(s.poll(&mut p, None).unwrap(), 1);
    assert_eq!(p[1].revents, POLLIN as i16);
    t.join().unwrap();
    s.close(w).unwrap();
    assert_eq!(s.poll(&mut p[..1], None).unwrap(), 1);
    assert_eq!(p[0].revents, POLLHUP as i16);
}

#[test]
fn epoll_modes() {
    let s = session();
    let ep = s.epoll_create(EPOLL_CLOEXEC).unwrap();
    let (r, w) = s.pipe2(O_NONBLOCK).unwrap();
    let mut out = [EpollEvent::default(); 4];
    let mut wait = |ms: u64| {
        let n = s.epoll_wait(ep, &mut out, Some(MS * ms as u32)).unwrap();
        out[..n].to_vec()
    };
    let ev = |events, data| EpollEvent { events, data };
    s.epoll_ctl(ep, EPOLL_CTL_ADD, r, ev(POLLIN, 1)).unwrap();
    assert_eq!(s.epoll_ctl(ep, EPOLL_CTL_ADD, r, ev(POLLIN, 1)), Err(Errno::EEXIST));
    assert!(wait(0).is_empty());
    s.write(w, b"ab").unwrap();
    assert_eq!(wait(0), [ev(POLLIN, 1)]);
    assert_eq!(wait(0), [ev(POLLIN, 1)]);
    s.read(r, &mut [0; 8]).unwrap();
    assert!(wait(0).is_empty());
    s.epoll_ctl(ep, EPOLL_CTL_MOD, r, ev(POLLIN | EPOLLET, 2)).unwrap();
    s.write(w, b"ab").unwrap();
    assert_eq!(wait(0), [ev(POLLIN, 2)]);
    assert!(wait(0).is_empty());
    s.write(w, b"ab").unwrap();
    assert_eq!(wait(0), [ev(POLLIN, 2)]);
    s.epoll_ctl(ep, EPOLL_CTL_MOD, r, ev(POLLIN | EPOLLONESHOT, 3)).unwrap();
    assert_eq!(wait(0), [ev(POLLIN, 3)]);
    s.write(w, b"ab").unwrap();
    assert!(wait(5).is_empty());
    s.epoll_ctl(ep, EPOLL_CTL_MOD, r, ev(POLLIN, 4)).unwrap();
    assert_eq!(wait(0), [ev(POLLIN, 4)]);
    s.epoll_ctl(ep, EPOLL_CTL_DEL, r, ev(0, 0)).unwrap();
    assert!(wait(0).is_empty());
    assert_eq!(s.epoll_ctl(ep, EPOLL_CTL_DEL, r, ev(0, 0)), Err(Errno::ENOENT));
    let f = s.open(format!("{APP}/f"), O_CREAT | O_RDWR, 0o600).unwrap();
    assert_eq!(s.epoll_ctl(ep, EPOLL_CTL_ADD, f, ev(POLLIN, 1)), Err(Errno::EPERM));
    // An epoll set inside of another.
    let outer = s.epoll_create(0).unwrap();
    s.epoll_ctl(outer, EPOLL_CTL_ADD, ep, ev(POLLIN, 77)).unwrap();
    assert_eq!(s.epoll_ctl(ep, EPOLL_CTL_ADD, outer, ev(POLLIN, 1)), Err(Errno::ELOOP));
    s.epoll_ctl(ep, EPOLL_CTL_ADD, r, ev(POLLIN, 5)).unwrap();
    let mut got = [EpollEvent::default(); 2];
    assert_eq!(s.epoll_wait(outer, &mut got, None).unwrap(), 1);
    assert_eq!(got[0].data, 77);
}

#[test]
fn epoll_wakes_a_thread_like_a_looper() {
    let s = session();
    let ep = s.epoll_create(0).unwrap();
    let e = s.eventfd(0, EFD_NONBLOCK).unwrap();
    s.epoll_ctl(ep, EPOLL_CTL_ADD, e, EpollEvent { events: POLLIN, data: 0 }).unwrap();
    let count = 20_000;
    let os = s.os.clone();
    let t = std::thread::spawn(move || {
        for _ in 0..count {
            os.write(e, &1u64.to_le_bytes()).unwrap();
        }
    });
    let (mut sum, mut out, mut b) = (0, [EpollEvent::default(); 16], [0; 8]);
    while sum < count {
        assert_eq!(s.epoll_wait(ep, &mut out, Some(Duration::from_secs(10))).unwrap(), 1, "at {sum}");
        s.read(e, &mut b).unwrap();
        sum += u64::from_le_bytes(b);
    }
    t.join().unwrap();
}

#[test]
fn futex_mutex_under_load() {
    let s = session();
    let lock = AtomicU32::new(0);
    let addr = lock.as_ptr() as usize;
    let mut sum = 0u64;
    let total = &raw mut sum as usize;
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let os = &s.os;
                for _ in 0..20_000 {
                    if lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
                        while lock.swap(2, Ordering::Acquire) != 0 {
                            // SAFETY: the word lives through the scope.
                            let _ = unsafe { os.futex_wait(addr, 2, None, u32::MAX) };
                        }
                    }
                    // SAFETY: the lock lets one thread in here at a time.
                    unsafe { *(total as *mut u64) += 1 };
                    if lock.swap(0, Ordering::Release) == 2 {
                        os.futex_wake(addr, 1, u32::MAX).unwrap();
                    }
                }
            });
        }
    });
    assert_eq!(sum, 80_000);
}

#[test]
fn a_long_wait_is_a_rest() {
    let s = session();
    let rests = Arc::new(AtomicU32::new(0));
    let word = AtomicU32::new(0);
    let at = word.as_ptr() as usize;
    let wait = |time: Duration| {
        s.os.task().note_work();
        // SAFETY: the word lives until the end of the test.
        assert_eq!(unsafe { s.futex_wait(at, 0, deadline_after(time), u32::MAX) }, Err(Errno::ETIMEDOUT));
        rests.load(Ordering::SeqCst)
    };
    let heard = rests.clone();
    s.os.task().set_spare(Some(Box::new(move || {
        heard.fetch_add(1, Ordering::SeqCst);
    })));
    assert_eq!(wait(20 * MS), 0);
    // Only once, however long it is.
    assert_eq!(wait(4200 * MS), 1);
    s.os.task().set_spare(None);
}

/// Two processes have the same memory at different addresses.
#[test]
fn a_word_in_common_memory_wakes_another_process() {
    const SIZE: usize = 4096;
    let s = session();
    let map = |os: &Os, fd: i32| {
        // SAFETY: a new mapping changes nothing that exists.
        let at = unsafe { os.mmap(0, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) }.unwrap();
        // SAFETY: the mapping stays until the end of the test, and words in it are only used with atomic operations.
        (at, unsafe { AtomicU32::from_ptr((at + 64) as *mut u32) })
    };
    let ashmem = || {
        let fd = s.open("/dev/ashmem", O_RDWR, 0).unwrap();
        s.ioctl(fd, ASHMEM_SET_SIZE, SIZE, &mut []).unwrap();
        fd
    };
    let memory = s.memfd_create("words", 0).unwrap();
    s.ftruncate(memory, SIZE as i64).unwrap();
    // The last one is other memory, with words at the same places.
    let files = [memory, ashmem(), ashmem()];
    let child = Child { folder: "/".into(), files: files.to_vec(), ..Child::default() };
    let (other, _end) = s.child(child).unwrap();
    let (wrong, _) = map(&s.os, files[2]);
    for (theirs, fd) in (0..2).zip(files) {
        let ((at, word), (there, same)) = (map(&s.os, fd), map(&other, theirs));
        assert_ne!(at, there);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                // SAFETY: the word stays mapped.
                let result = unsafe { other.futex_wait(there + 64, 0, deadline_after(5000 * MS), u32::MAX) };
                (result, same.load(Ordering::SeqCst))
            });
            // A move to the same word only counts those that wait.
            // SAFETY: as above.
            while unsafe { s.futex_requeue(at + 64, at + 64, 0, 1, None) }.unwrap() == 0 {
                assert!(!waiter.is_finished(), "nobody finds the thread that waits");
                std::thread::sleep(MS);
            }
            assert_eq!(s.futex_wake(wrong + 64, 9, u32::MAX), Ok(0));
            word.store(7, Ordering::SeqCst);
            assert_eq!(s.futex_wake(at + 64, 9, u32::MAX), Ok(1));
            assert_eq!(waiter.join().unwrap(), (Ok(()), 7));
        });
    }
}

#[test]
fn futex_operations() {
    let s = session();
    let (a, b) = (AtomicU32::new(5), AtomicU32::new(0));
    let (pa, pb) = (a.as_ptr() as usize, b.as_ptr() as usize);
    // SAFETY: both words live until the end of the test.
    unsafe {
        assert_eq!(s.futex_wait(pa, 4, None, 1), Err(Errno::EAGAIN));
        assert_eq!(s.futex_wait(pa, 5, deadline_after(5 * MS), 1), Err(Errno::ETIMEDOUT));
        assert_eq!(s.futex_wait(pa + 1, 5, None, 1), Err(Errno::EINVAL));
        std::thread::scope(|scope| {
            let waiters: Vec<_> = (0..3)
                .map(|i| {
                    let os = &s.os;
                    scope.spawn(move || os.futex_wait(pa, 5, None, 1 << i))
                })
                .collect();
            // A move to the same word only counts those that wait.
            while s.futex_requeue(pa, pa, 0, 9, None).unwrap() < 3 {
                std::thread::sleep(MS);
            }
            assert_eq!(s.futex_wake(pa, 9, 1 << 7).unwrap(), 0);
            assert_eq!(s.futex_wake(pa, 9, 1 << 1).unwrap(), 1);
            assert_eq!(s.futex_requeue(pa, pb, 1, 9, Some(4)), Err(Errno::EAGAIN));
            assert_eq!(s.futex_requeue(pa, pb, 1, 9, Some(5)).unwrap(), 2);
            assert_eq!(s.futex_wake(pa, 9, u32::MAX).unwrap(), 0);
            assert_eq!(s.futex_wake(pb, 9, u32::MAX).unwrap(), 1);
            for w in waiters {
                w.join().unwrap().unwrap();
            }
        });
        // Adds 3 to the second word and wakes there if it was below 1.
        assert_eq!(s.futex_wake_op(pa, pb, 1, 1, 1 << 28 | 2 << 24 | 3 << 12 | 1).unwrap(), 0);
        assert_eq!(b.load(Ordering::SeqCst), 3);
        b.store(0, Ordering::SeqCst);
        s.futex_lock_pi(pb, None, false).unwrap();
        assert_eq!(b.load(Ordering::SeqCst), s.gettid() as u32);
        assert_eq!(s.futex_lock_pi(pb, None, false), Err(Errno::EDEADLK));
        std::thread::scope(|scope| {
            let os = &s.os;
            let t = scope.spawn(move || {
                assert_eq!(os.futex_unlock_pi(pb), Err(Errno::EPERM));
                os.futex_lock_pi(pb, None, false).unwrap();
                os.futex_unlock_pi(pb).unwrap();
            });
            std::thread::sleep(10 * MS);
            s.futex_unlock_pi(pb).unwrap();
            t.join().unwrap();
        });
    }
}

#[test]
fn threads_have_numbers_and_names() {
    let s = session();
    assert_eq!(s.gettid(), s.getpid());
    let os = s.os.clone();
    let task = s.new_thread("a name that is too long");
    let tid = task.tid();
    std::thread::spawn(move || {
        os.adopt_thread(task);
        assert_eq!(os.gettid(), tid);
        assert_eq!(os.task().name(), "a name that is ");
        os.thread_exit();
    })
    .join()
    .unwrap();
    assert!(s.thread(tid).is_none());
}

#[test]
fn the_guest_sees_its_own_threads_only() {
    let s = session();
    let name_of = |tid: i32| {
        let fd = s.open(format!("/proc/self/task/{tid}/comm"), O_RDONLY, 0)?;
        let mut name = [0; 32];
        let count = s.read(fd, &mut name)?;
        s.close(fd)?;
        Ok::<_, Errno>(String::from_utf8_lossy(&name[..count]).trim_end().to_owned())
    };
    let count = || s.read_dir("/proc/self/task").unwrap().len();
    s.await_threads(["binder:1_2", "binder:1_1", "Signal Catcher"]);
    assert_eq!((count(), s.threads().len()), (4, 4));
    assert_eq!(s.awaited_thread("binder:").as_deref(), Some("binder:1_1"));
    let on_a_thread =
        |work: &(dyn Fn() + Sync)| std::thread::scope(|scope| scope.spawn(work).join().unwrap());
    on_a_thread(&|| {
        let helper = s.gettid();
        assert_eq!((count(), name_of(helper)), (4, Err(Errno::ENOENT)));
        assert!(s.enter_thread("com.example.worker.one"));
        assert!(!s.enter_thread("again"));
        assert_eq!((count(), s.gettid(), name_of(helper).unwrap().as_str()), (5, helper, "mple.worker.one"));
        s.thread_exit();
        assert_eq!(count(), 4);
    });
    // One that a phone has from the start keeps its number when it comes.
    on_a_thread(&|| {
        let expected = s.threads().iter().find(|thread| thread.name() == "binder:1_1").unwrap().tid();
        assert!(s.enter_thread("binder:1_1"));
        assert_eq!((count(), s.gettid()), (4, expected));
        assert_eq!(s.awaited_thread("binder:").as_deref(), Some("binder:1_2"));
    });
    let task = s.new_thread("first");
    for (name, short) in
        [("com.example@worker.one", "com.example@wor"), ("a name without an end", "a name without ")]
    {
        task.set_java_name(name);
        assert_eq!(task.name(), short);
    }
}
