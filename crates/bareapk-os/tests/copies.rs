//! Processes that `fork` makes: the same addresses, and contents of their own. One thread plays all of them here.

mod common;

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::{ChildEnd, Errno, Neighbor, Os, fault};
use common::{Session, session};
use parking_lot::Mutex;

const RW: i32 = PROT_READ | PROT_WRITE;
const ANON: i32 = MAP_PRIVATE | MAP_ANONYMOUS;
const PAGE: usize = GUEST_PAGE;

/// Notes what it hears.
#[derive(Default)]
struct Listener {
    questions: AtomicUsize,
    code: Mutex<Vec<Range<usize>>>,
}

impl Neighbor for Listener {
    fn look_up(&self) {
        self.questions.fetch_add(1, Ordering::SeqCst);
    }

    fn code_changed(&self, range: Range<usize>) {
        self.code.lock().push(range);
    }
}

fn program() -> (Session, Arc<Listener>) {
    fault::install();
    let (session, listener) = (session(), Arc::new(Listener::default()));
    session.take_turns(listener.clone());
    session.task().begin_turn();
    (session, listener)
}

fn copy(os: &Os) -> (Arc<Os>, ChildEnd) {
    let (child, end) = os.copy().unwrap();
    child.become_main_thread();
    child.take_turns(Arc::new(Listener::default()));
    (child, end)
}

fn turn(from: &Os, to: &Os) {
    from.task().end_turn();
    to.task().begin_turn();
}

fn map(os: &Os, pages: usize, prot: i32, flags: i32) -> usize {
    // SAFETY: a new mapping changes nothing that exists.
    unsafe { os.mmap(0, pages * PAGE, prot, flags, -1, 0).unwrap() }
}

fn protect(os: &Os, at: usize, pages: usize, prot: i32) {
    // SAFETY: the tests use what they have mapped only by functions that notice a fault.
    unsafe { os.mprotect(at, pages * PAGE, prot).unwrap() }
}

fn write(at: usize, value: u8) {
    fault::copy_to(at, &[value; PAGE]).unwrap();
}

/// The value that a whole page has.
fn read(at: usize) -> Result<u8, Errno> {
    let mut page = [0; PAGE];
    fault::copy_from(at, &mut page)?;
    assert!(page.iter().all(|b| *b == page[0]), "a page at {at:#x} is torn");
    Ok(page[0])
}

#[test]
fn a_copy_changes_only_its_own_memory() {
    let (parent, _) = program();
    let at = map(&parent, 8, RW, ANON);
    (0..8).for_each(|i| write(at + i * PAGE, i as u8 + 1));
    protect(&parent, at + PAGE, 1, PROT_READ);
    protect(&parent, at + 2 * PAGE, 1, PROT_NONE);
    let (child, end) = copy(&parent);
    assert_eq!(read(at), Ok(1));
    write(at, 101);
    // What the parent could only read, or not even that.
    protect(&child, at + PAGE, 2, RW);
    assert_eq!((read(at + PAGE), read(at + 2 * PAGE)), (Ok(2), Ok(3)));
    write(at + PAGE, 102);
    write(at + 2 * PAGE, 103);
    // SAFETY: only functions that notice a fault use the memory.
    unsafe {
        child.madvise(at + 3 * PAGE, PAGE, MADV_DONTNEED).unwrap();
        child.munmap(at + 4 * PAGE, PAGE).unwrap();
        let fixed = ANON | MAP_FIXED;
        assert_eq!(child.mmap(at + 5 * PAGE, PAGE, RW, fixed, -1, 0), Ok(at + 5 * PAGE));
        assert_eq!(
            child.mmap(at + 5 * PAGE, PAGE, RW, fixed | MAP_FIXED_NOREPLACE, -1, 0),
            Err(Errno::EEXIST)
        );
        // A mapping that the place cannot change back from.
        let shared = MAP_SHARED | MAP_ANONYMOUS | MAP_FIXED;
        assert_eq!(child.mmap(at + 6 * PAGE, PAGE, RW, shared, -1, 0), Err(Errno::ENOMEM));
    }
    assert_eq!((read(at + 3 * PAGE), read(at + 5 * PAGE)), (Ok(0), Ok(0)));
    assert!(child.memory().area(at + 4 * PAGE).is_none() && parent.memory().area(at + 4 * PAGE).is_some());
    turn(&child, &parent);
    protect(&parent, at + 2 * PAGE, 1, PROT_READ);
    assert_eq!((0..8).map(|i| read(at + i * PAGE).unwrap()).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7, 8]);
    write(at + 7 * PAGE, 108);
    turn(&parent, &child);
    let there = [0, 1, 2, 3, 5, 6, 7].map(|i| read(at + i * PAGE).unwrap());
    assert_eq!(there, [101, 102, 103, 0, 0, 7, 8]);
    // The end of a copy takes nothing from the parent.
    let own = map(&child, 1, RW, ANON);
    write(own, 177);
    child.task().end_turn();
    // SAFETY: the copy has no threads.
    unsafe { child.release() };
    end.tell(0);
    assert!(child.memory().areas().is_empty());
    // Another test can have the place already.
    let mut byte = [0];
    assert_ne!(fault::copy_from(own, &mut byte).map(|()| byte[0]), Ok(177));
    parent.task().begin_turn();
    assert_eq!((read(at), read(at + 4 * PAGE), read(at + 7 * PAGE)), (Ok(1), Ok(5), Ok(108)));
}

#[test]
fn common_memory_stays_common() {
    let (parent, listener) = program();
    let common = map(&parent, 1, RW, MAP_SHARED | MAP_ANONYMOUS);
    let code = map(&parent, 1, RW | PROT_EXEC, ANON);
    write(code, 1);
    let (child, _end) = copy(&parent);
    write(common, 7);
    write(code, 2);
    turn(&child, &parent);
    assert_eq!((read(common), read(code)), (Ok(7), Ok(1)));
    let heard = listener.code.lock().clone();
    assert!(heard.iter().any(|range| range.contains(&code)), "{heard:x?}");
    write(common, 8);
    // Words in it wake the threads of all.
    let waiter = std::thread::spawn({
        let child = child.clone();
        move || {
            fault::install();
            child.adopt_thread(child.main_task());
            child.task().begin_turn();
            // SAFETY: the word stays mapped.
            let result = unsafe { child.futex_wait(common, 0x0808_0808, None, u32::MAX) };
            let there = read(common);
            child.task().end_turn();
            (result, there)
        }
    });
    let mut woken = 0;
    while woken == 0 {
        parent.task().away(|| std::thread::sleep(Duration::from_millis(1)));
        write(common, 9);
        woken = parent.futex_wake(common, 1, u32::MAX).unwrap();
        if woken == 0 {
            write(common, 8);
        }
    }
    parent.task().end_turn();
    assert_eq!(waiter.join().unwrap(), (Ok(()), Ok(9)));
}

#[test]
fn nobody_waits_for_ever() {
    let (parent, listener) = program();
    let counts = map(&parent, 1, RW, ANON);
    let (child, _end) = copy(&parent);
    child.task().end_turn();
    let is_over = std::sync::atomic::AtomicBool::new(false);
    let is_over = &is_over;
    // Both work all the time and only ask whether somebody waits.
    let work = |os: Arc<Os>, step: u8| {
        move || {
            fault::install();
            let task = os.main_task();
            os.adopt_thread(task.clone());
            task.begin_turn();
            let (mut value, mut turns) = (read(counts).unwrap(), 0);
            while !is_over.load(Ordering::SeqCst) {
                value = value.wrapping_add(step);
                write(counts, value);
                task.give_way();
                assert_eq!(read(counts), Ok(value));
                turns += 1;
            }
            task.end_turn();
            turns
        }
    };
    parent.task().end_turn();
    let (os, copy) = (parent.os.clone(), child.clone());
    let counts = std::thread::scope(|s| {
        let threads = [s.spawn(work(os, 1)), s.spawn(work(copy, 3))];
        std::thread::sleep(Duration::from_millis(200));
        is_over.store(true, Ordering::SeqCst);
        threads.map(|t| t.join().unwrap())
    });
    assert!(counts.iter().all(|turns| *turns > 0), "{counts:?}");
    assert!(listener.questions.load(Ordering::SeqCst) > 0);
}

#[test]
fn others_go_on_after_the_end_of_one() {
    let (parent, _) = program();
    map(&parent, 1, RW, ANON);
    for _ in 0..200 {
        let (child, end) = copy(&parent);
        let (grandchild, last_end) = copy(&child);
        std::thread::scope(|s| {
            for os in [&parent.os, &child] {
                s.spawn(|| {
                    fault::install();
                    let task = os.main_task();
                    os.adopt_thread(task.clone());
                    task.begin_turn();
                    task.end_turn();
                });
            }
            // They wait, and the one whose turn it is goes away.
            std::thread::sleep(Duration::from_micros(200));
            grandchild.task().end_turn();
            // SAFETY: the copy has no threads.
            unsafe { grandchild.release() };
        });
        last_end.tell(0);
        // SAFETY: as above.
        unsafe { child.release() };
        end.tell(0);
        parent.task().begin_turn();
    }
}

#[test]
fn a_large_process_has_no_copy() {
    let (parent, _) = program();
    let at = map(&parent, (300 << 20) / PAGE, PROT_NONE, ANON);
    let (child, end) = copy(&parent);
    child.task().end_turn();
    // SAFETY: the copy has no threads.
    unsafe { child.release() };
    end.withdraw();
    parent.task().begin_turn();
    protect(&parent, at, (300 << 20) / PAGE, RW);
    assert_eq!(parent.copy().err(), Some(Errno::ENOMEM));
    write(at, 1);
    assert_eq!(read(at), Ok(1));
}
