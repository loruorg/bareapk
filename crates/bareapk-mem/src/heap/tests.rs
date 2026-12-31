use std::alloc::{GlobalAlloc, Layout};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;

const HEAP: Allocator = Allocator;

/// The heap belongs to the whole process, so a test that counts its pages must be alone.
static ALONE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

/// A small generator, so that each run does the same.
struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    /// Small sizes are as common as in a program.
    fn size(&mut self) -> usize {
        let most = [64, 64, 512, 512, 4096, 40_000, 300_000][self.next(7)];
        self.next(most) + 1
    }
}

/// Objects that carry their number in each byte.
struct Object(*mut u8, Layout, u8);

// SAFETY: only the owner of the value uses the memory.
unsafe impl Send for Object {}

impl Object {
    fn new(random: &mut Random) -> Object {
        let layout = layout(random.size(), 1 << random.next(8));
        let mark = random.next(255) as u8 + 1;
        // SAFETY: the size is not zero, and the bytes belong to the object.
        unsafe {
            let p = if random.next(4) == 0 {
                let p = HEAP.alloc_zeroed(layout);
                assert!((0..layout.size()).all(|i| *p.add(i) == 0), "not zero: {layout:?}");
                p
            } else {
                HEAP.alloc(layout)
            };
            assert!(!p.is_null() && (p as usize).is_multiple_of(layout.align()), "{layout:?}");
            p.write_bytes(mark, layout.size());
            Object(p, layout, mark)
        }
    }

    fn check(&self, len: usize) {
        // SAFETY: the object has at least `len` bytes.
        assert!((0..len).all(|i| unsafe { *self.0.add(i) } == self.2), "damaged: {:?}", self.1);
    }

    fn resize(self, size: usize) -> Object {
        // SAFETY: the object is given up for the new one.
        let p = unsafe { HEAP.realloc(self.0, self.1, size) };
        assert!((p as usize).is_multiple_of(self.1.align()));
        let new = Object(p, layout(size, self.1.align()), self.2);
        new.check(size.min(self.1.size()));
        // SAFETY: the bytes belong to the object.
        unsafe { p.write_bytes(self.2, size) };
        new
    }

    fn free(self) {
        self.check(self.1.size());
        // SAFETY: the object has this layout and nobody uses it later.
        unsafe { HEAP.dealloc(self.0, self.1) };
    }
}

#[test]
fn threads_share_the_heap() {
    const ROUNDS: usize = 30_000;
    let _alone = alone();
    let (sender, receiver) = std::sync::mpsc::channel::<Object>();
    std::thread::scope(|scope| {
        for seed in 1..=4u64 {
            let sender = sender.clone();
            scope.spawn(move || {
                let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                let mut own = Vec::new();
                for _ in 0..ROUNDS {
                    match random.next(8) {
                        0..4 => own.push(Object::new(&mut random)),
                        4 if !own.is_empty() => {
                            let object = own.swap_remove(random.next(own.len()));
                            own.push(object.resize(random.size()));
                        }
                        // Another thread frees it.
                        5 if !own.is_empty() => sender.send(own.swap_remove(random.next(own.len()))).unwrap(),
                        _ if own.len() > 300 => own.drain(..200).for_each(Object::free),
                        _ => {}
                    }
                }
                own.into_iter().for_each(Object::free);
            });
        }
        drop(sender);
        scope.spawn(move || receiver.into_iter().for_each(Object::free));
    });
}

#[test]
fn free_pages_go_back() {
    const SIZE: usize = 24 << 20;
    let _alone = alone();
    // SAFETY: each object is freed once, with its layout.
    unsafe {
        let large = layout(SIZE, 1 << 16);
        let p = HEAP.alloc(large);
        assert!((p as usize).is_multiple_of(1 << 16));
        p.write_bytes(7, SIZE);
        HEAP.dealloc(p, large);
        trim();
        // The test program itself can have taken some new pages since then, and they come in groups of 64 KB.
        assert!(heap_use().free < 64 << 10);
        let p = HEAP.alloc_zeroed(large);
        assert!((0..SIZE).step_by(509).all(|i| *p.add(i) == 0));
        HEAP.dealloc(p, large);
    }
}

#[test]
fn free_pages_go_back_by_themselves() {
    const SIZE: usize = 40 << 20;
    let _alone = alone();
    crate::prepare_process();
    let large = layout(SIZE, 16);
    let start = std::time::Instant::now();
    // The first try can come before the thread runs.
    loop {
        // SAFETY: the object is freed once, with its layout.
        unsafe {
            let p = HEAP.alloc(large);
            p.write_bytes(7, SIZE);
            HEAP.dealloc(p, large);
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
        if heap_use().free < SIZE / 2 {
            break;
        }
        assert!(start.elapsed().as_secs() < 20, "{:?}", heap_use());
    }
}

#[test]
fn pages_in_turn_stay() {
    let pages = Pages::new();
    let turn = |count| {
        let (at, is_zero) = pages.take(count, PAGE).unwrap();
        pages.give(at, count);
        (at, is_zero)
    };
    let (first, second) = (pages.take(600, PAGE).unwrap().0, pages.take(400, PAGE).unwrap().0);
    pages.give(first, 600);
    pages.give(second, 400);
    // They were in use a moment ago.
    assert!(pages.trim_spare());
    assert_eq!((turn(600), pages.count().1), ((first, false), 1000));
    // Nobody has needed the upper ones since then.
    assert!(pages.trim_spare());
    assert_eq!((turn(600), pages.count().1), ((first, false), 600));
    assert!(pages.trim_spare());
    // And now nobody needs any.
    assert!(!pages.trim_spare());
    assert_eq!((pages.count().1, turn(600)), (0, (first, true)));
}

#[test]
fn large_objects_grow_in_place() {
    let _alone = alone();
    // SAFETY: the object is freed once, with its last layout.
    unsafe {
        let mut size = 100 * PAGE;
        let mut p = HEAP.alloc(layout(size, 16));
        p.write_bytes(9, size);
        for _ in 0..6 {
            p = HEAP.realloc(p, layout(size, 16), size * 2);
            assert!((0..size).step_by(61).all(|i| *p.add(i) == 9));
            p.add(size).write_bytes(9, size);
            size *= 2;
        }
        p = HEAP.realloc(p, layout(size, 16), 3 * PAGE);
        assert!((0..3 * PAGE).all(|i| *p.add(i) == 9));
        HEAP.dealloc(p, layout(3 * PAGE, 16));
    }
}

#[test]
fn threads_keep_little() {
    let most: usize = CLASSES.iter().map(|c| usize::from(c.keep) * c.size as usize).sum();
    assert!(most <= 18 * PAGE, "{most}");
}
