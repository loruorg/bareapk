use super::sweep::free_pages;
use super::*;

fn heap() -> Heap {
    Heap::new(Arc::new(Space::new(false).unwrap()), 64 << 20, HeapImage::default()).unwrap()
}

#[test]
fn finds_whole_free_pages() {
    let lines: Vec<AtomicU64> = (0..LINES / 64).map(|_| AtomicU64::new(0)).collect();
    assert_eq!(free_pages(&lines, 4096), [(0, BLOCK)]);
    lines[0].store(1 << 33, Relaxed);
    assert_eq!(free_pages(&lines, 4096), [(0, 4096), (8192, BLOCK)]);
    assert_eq!(free_pages(&lines, 16384), [(16384, BLOCK)]);
    assert_eq!(free_pages(&lines, 65536), []);
}

/// Fills some blocks, keeps one object in every third block, and gives the rest back.
#[test]
fn free_memory_goes_back_and_living_objects_stay() {
    let heap = heap();
    let bump = Bump::default();
    let mut all = Vec::new();
    for i in 0..4000u32 {
        let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
        // SAFETY: the object is new and has 1024 bytes.
        unsafe { heap.space.at(at).cast::<[u32; 256]>().write([i + 1; 256]) };
        all.push((at, i + 1));
    }
    let used = heap.used();
    assert!((4000 * 1024..6000 * 1024).contains(&used), "{used}");
    bump.reset();
    heap.forget(heap.found());
    let kept: Vec<_> = all.iter().step_by(96).copied().collect();
    for (at, _) in &kept {
        heap.found().marks.set(*at);
        heap.found().mark_lines(*at, 1024);
    }
    let live = heap.sweep(heap.close(true));
    assert_eq!(live, kept.len() * 1024);
    // Without new marks, a collection of new objects frees what came since then and nothing else.
    for _ in 0..1000 {
        heap.alloc(&bump, 1024, Until::Full).unwrap();
    }
    bump.reset();
    assert_eq!(heap.sweep(heap.close(false)), live);
    heap.trim(|_, _| ());
    for (at, value) in &kept {
        // SAFETY: the object is alive.
        assert_eq!(unsafe { heap.space.at(*at).cast::<[u32; 256]>().read() }, [*value; 256]);
        assert!(heap.is_object(*at));
    }
    assert_eq!(all.iter().filter(|(at, _)| heap.is_object(*at)).count(), kept.len());
    // New objects are full of zeros, wherever they lie.
    for _ in 0..4000 {
        let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
        // SAFETY: as above.
        assert_eq!(unsafe { heap.space.at(at).cast::<[u32; 256]>().read() }, [0; 256]);
    }
}

/// Living objects everywhere leave holes, which have together more room than the heap may give.
#[test]
fn holes_have_the_limit_of_the_heap() {
    let heap = heap();
    let bump = Bump::default();
    let mut all = Vec::new();
    while let Some(at) = heap.alloc(&bump, 1024, Until::Full) {
        all.push(at);
    }
    assert!((60 << 20..=64 << 20).contains(&(all.len() * 1024)), "{}", all.len());
    bump.reset();
    for at in all.iter().step_by(2) {
        heap.found().marks.set(*at);
        heap.found().mark_lines(*at, 1024);
    }
    heap.sweep(heap.close(true));
    heap.set_max(40 << 20);
    let fill = |until| std::iter::from_fn(|| heap.alloc(&bump, 1024, until)).count() * 1024;
    let more = fill(Until::Full);
    assert!((7 << 20..=8 << 20).contains(&more), "{more}");
    assert!((40 << 20..=(40 << 20) + BLOCK as usize).contains(&heap.used()), "{}", heap.used());
    let room = fill(Until::Reserve);
    assert!(room >= RESERVE - 2 * BLOCK as usize, "{room}");
}

/// The addresses can end before the heap has the size that it may have. The error for that has room too, also the second one.
#[test]
fn the_error_has_room_without_addresses() {
    let ahead = HeapImage { end: APP_OBJECTS - (24 << 20), ..HeapImage::default() };
    let heap = Heap::new(Arc::new(Space::new(false).unwrap()), 64 << 20, ahead).unwrap();
    let bump = Bump::default();
    let fill = |size, until| std::iter::from_fn(|| heap.alloc(&bump, size, until)).count() * size as usize;
    for _ in 0..3 {
        let large = fill(3 << 20, Until::Full);
        let small = fill(64, Until::Full);
        assert!((21 << 20..24 << 20).contains(&(large + small)), "{large} + {small}");
        let room = fill(64, Until::Reserve);
        assert!(room >= RESERVE - BLOCK as usize, "{room}");
        bump.reset();
        heap.forget(heap.found());
        heap.sweep(heap.close(true));
    }
}

/// Objects of a little more than a chunk, and then small ones where they were.
#[test]
fn large_objects_waste_no_addresses() {
    let heap = heap();
    let bump = Bump::default();
    let len = CHUNK + LARGE_UNIT;
    let top = heap.lock().high;
    let mut all: Vec<u32> = std::iter::from_fn(|| heap.alloc(&bump, len, Until::Full)).collect();
    assert_eq!(all.len(), 63);
    assert!(top - heap.lock().high <= 63 * len + CHUNK, "{}", top - heap.lock().high);
    all.sort_unstable();
    assert!(all.windows(2).all(|w| w[0] + len == w[1]) && all[62] + len == top);
    for at in &all {
        // SAFETY: the object is new and has this size.
        unsafe { std::ptr::write_bytes(heap.space.at(*at), 0xff, len as usize) };
    }
    heap.sweep(heap.close(true));
    assert_eq!((heap.used(), heap.lock().large.free.len()), (0, 1));
    // As if the large ones had got all addresses once.
    let high = heap.lock().high;
    heap.lock().low = high;
    for _ in 0..8 << 10 {
        let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
        // SAFETY: as above.
        assert_eq!(unsafe { heap.space.at(at).cast::<[u32; 256]>().read() }, [0; 256]);
        assert!(at >= high && heap.is_object(at) && !heap.is_large(at));
    }
    // One chunk more stays free for the error.
    assert_eq!(heap.lock().high, high + (8 << 20) + CHUNK);
}

/// Small objects can get the place of a large one. With the mark of that, a new object would count as old, and what only it leads
/// to would be lost.
#[test]
fn dead_large_objects_leave_no_marks() {
    const SIZE: u32 = LARGE;
    let heap = heap();
    let bump = Bump::default();
    let large: Vec<u32> =
        (0..CHUNK * 4 / SIZE).map(|_| heap.alloc(&bump, SIZE, Until::Full).unwrap()).collect();
    for at in &large {
        heap.found().marks.set(*at);
    }
    heap.sweep(heap.close(true));
    // As if the large ones had got all addresses once, except for some in front of them.
    let high = heap.lock().high;
    heap.lock().low = high - CHUNK / 2;
    // A collection beside the app finds that they are dead.
    heap.forget(heap.next_found());
    heap.turn_found();
    heap.sweep(heap.close(true));
    // The first chunk leaves free addresses where large objects were, and the second one covers them while the next collection
    // works.
    let fill =
        || (0..CHUNK / 1024).map(|_| heap.alloc(&bump, 1024, Until::Full).unwrap()).collect::<Vec<_>>();
    let first = fill();
    heap.forget(heap.next_found());
    let new = fill();
    heap.turn_found();
    let places = first.iter().chain(&new).filter(|at| large.contains(at)).count();
    assert!(places as u32 > CHUNK / SIZE, "{places}");
    let old: Vec<_> = new.iter().filter(|at| heap.is_old(**at)).collect();
    assert!(old.is_empty(), "{old:x?}");
}

/// The free memory between small and large objects can be packed together with the last small ones. When it is handed out, that
/// must not come back over the new objects.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn packed_memory_is_handed_out() {
    let heap = heap();
    let bump = Bump::default();
    let large: Vec<u32> = (0..4).map(|_| heap.alloc(&bump, CHUNK, Until::Full).unwrap()).collect();
    let end = large.iter().max().unwrap() + CHUNK;
    heap.sweep(heap.close(true));
    // The free part begins in the middle of what is packed together.
    let low = heap.lock().high - CHUNK / 2 - BLOCK;
    heap.lock().low = low;
    let fill = |first: u32| {
        let make = |i| {
            let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
            // SAFETY: the object is new and has 1024 bytes.
            unsafe { heap.space.at(at).cast::<[u32; 256]>().write([first + i; 256]) };
            (at, first + i)
        };
        (0..CHUNK / 1024).map(make).collect::<Vec<_>>()
    };
    let mut all = fill(1);
    bareapk_os::fault::watch_packed_memory();
    let cold = bareapk_mem::Cold::new().unwrap();
    let parts = vec![(heap.space.at(low) as usize, (end - low) as usize)];
    // SAFETY: nobody uses the memory until it is open, and then the handler gets each fault.
    unsafe { cold.close(bareapk_mem::Contents { parts, mapped: &[], dead: &[] }) }.unwrap();
    cold.open();
    all.append(&mut fill(1 << 20));
    for (at, value) in all {
        // SAFETY: the object is alive.
        assert_eq!(unsafe { heap.space.at(at).cast::<[u32; 256]>().read() }, [value; 256], "{at:#x}");
    }
}

/// A note for a static field must lead to its class, wherever that lies.
#[test]
fn objects_of_an_app_are_found_from_their_end() {
    let heap = heap();
    heap.fill_app_part().unwrap();
    for size in (0..400).map(|i| 200 + i % 7 * 136) {
        let at = heap.alloc_immortal(size).unwrap();
        assert!(at >= APP_OBJECTS);
        let last = at + size - 8;
        let (mut found, note) = (Vec::new(), last & !511);
        heap.each_object_between(note, note + 512, |o| found.push(o));
        assert!(found.contains(&at) && heap.find_object(last) == Some(at), "{at:#x} with {size} bytes");
    }
}

/// Without this a busy app would take new memory at each collection, until the heap is full.
#[test]
fn empty_blocks_are_there_before_the_sweep() {
    let heap = heap();
    let bump = Bump::default();
    let fill = |bytes: u32| (0..bytes / 1024).for_each(|_| _ = heap.alloc(&bump, 1024, Until::Full).unwrap());
    fill(CHUNK * 8);
    bump.reset();
    heap.sweep(heap.close(true));
    let end = heap.lock().low;
    for full in [false, true, false, true] {
        fill(CHUNK * 2);
        bump.reset();
        let rubbish = heap.close(full);
        fill(CHUNK * 2);
        bump.reset();
        heap.sweep(rubbish);
        assert_eq!(heap.lock().low, end, "full {full}");
    }
}

/// The system can put the collector aside while it works beside the app.
#[test]
fn an_app_does_not_outrun_the_collector_for_ever() {
    let space = Arc::new(Space::new(false).unwrap());
    let heap = Heap::new(space, 256 << 20, HeapImage::default()).unwrap();
    let bump = Bump::default();
    let fill = || std::iter::from_fn(|| heap.alloc(&bump, 1024, Until::Due)).count() * 1024;
    let first = fill();
    assert!(first <= MOST_STEP, "{first}");
    heap.is_marking.store(true, Relaxed);
    let more = fill();
    assert!((MOST_STEP..3 * MOST_STEP).contains(&more), "{more}");
    // The thread with sound goes on.
    assert!(heap.alloc(&Bump::default(), 1024, Until::Full).is_some());
}

/// Old objects that died stay until somebody looks at all of them. The thread for it comes late on a busy computer.
#[test]
fn a_heap_knows_that_nobody_has_looked_for_long() {
    let heap = Heap::new(Arc::new(Space::new(false).unwrap()), 256 << 20, HeapImage::default()).unwrap();
    let bump = Bump::default();
    let keep = |megabytes: u32, full| {
        for _ in 0..megabytes << 10 {
            let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
            heap.found().marks.set(at);
            heap.found().mark_lines(at, 1024);
        }
        bump.reset();
        heap.sweep(heap.close(full));
        (heap.wants_full(), heap.is_behind())
    };
    assert_eq!(keep(8, true), (false, false));
    assert_eq!(keep(24, false), (true, false));
    assert_eq!(keep(24, false), (true, true));
    assert_eq!(keep(1, true), (false, false));
}

/// An object can pass many blocks whose holes are too small for it. Then a thread with sound must not look like one that makes
/// much garbage.
#[test]
fn holes_that_do_not_fit_are_no_garbage() {
    let heap = heap();
    let bump = Bump::default();
    let all: Vec<u32> =
        (0..CHUNK * 4 / 1024).map(|_| heap.alloc(&bump, 1024, Until::Full).unwrap()).collect();
    bump.reset();
    for at in all.iter().step_by(2) {
        heap.found().marks.set(*at);
        heap.found().mark_lines(*at, 1024);
    }
    heap.sweep(heap.close(true));
    assert!(heap.lock().holes.len() > 100);
    let sound = Bump::default();
    heap.alloc(&sound, 1936, Until::Full).unwrap();
    assert!(sound.taken.get() <= BLOCK, "{}", sound.taken.get());
    // The next ones fill the same block.
    (0..15).for_each(|_| _ = heap.alloc(&sound, 1936, Until::Full).unwrap());
    assert!(sound.taken.get() <= BLOCK, "{}", sound.taken.get());
}

/// Whoever has the lock can stand still for long on a busy computer.
#[test]
fn a_thread_gets_a_block_while_another_one_has_the_lock() {
    let heap = heap();
    let make = |bump: &Bump| heap.alloc(bump, 1024, Until::Full).unwrap();
    let bump = Bump::default();
    (0..CHUNK / 1024).for_each(|_| _ = make(&bump));
    bump.reset();
    heap.sweep(heap.close(true));
    let lock = heap.lock();
    std::thread::scope(|s| {
        let thread = s.spawn(|| {
            let bump = Bump::default();
            for _ in 0..40 {
                let at = make(&bump);
                // SAFETY: the object is new and has 1024 bytes.
                assert_eq!(unsafe { heap.space.at(at).cast::<[u32; 256]>().read() }, [0; 256]);
            }
        });
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !thread.is_finished() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        let waits = !thread.is_finished();
        drop(lock);
        assert!(!waits);
    });
    // At rest the reserve goes back with all other empty blocks.
    heap.trim(|_, _| ());
    assert_eq!(heap.reserve.empty().count(), 0);
}

/// The others are a thread with sound, and one that holds large things outside of the heap.
#[test]
fn who_makes_the_garbage_collects_it() {
    let heap = heap();
    let (garbage, sound) = (Bump::default(), Bump::default());
    while heap.alloc(&garbage, 1024, Until::Due).is_some() {}
    heap.alloc(&sound, 1024, Until::Full).unwrap();
    assert!(!heap.may_go_on(&garbage) && heap.may_go_on(&sound));
    while heap.may_go_on(&sound) {
        heap.alloc(&sound, 1024, Until::Full).unwrap();
    }
    let taken = sound.taken.get() as usize;
    assert!((START_STEP / 8..START_STEP / 4).contains(&taken), "{taken}");
    sound.reset();
    assert!(heap.may_go_on(&sound));
    // A long pause makes the next collection due earlier.
    heap.adapt(Duration::from_millis(40), Duration::from_millis(100));
    assert!(heap.may_go_on(&sound));
    heap.note_native(START_STEP);
    assert!(!heap.may_go_on(&sound), "nobody else may come to collect");
}

/// An app that works all the time never rests, and it keeps only what it needs.
#[test]
fn a_busy_app_gives_back_what_it_has_not_needed() {
    let heap = heap();
    let bump = Bump::default();
    let fill = |bytes: u32| {
        for _ in 0..bytes / 1024 {
            let at = heap.alloc(&bump, 1024, Until::Full).unwrap();
            // SAFETY: the object is new and has 1024 bytes.
            let object = unsafe { &mut *heap.space.at(at).cast::<[u32; 256]>() };
            assert_eq!(*object, [0; 256]);
            object.fill(1);
        }
        bump.reset();
        heap.sweep(heap.close(false));
    };
    let waiting = || {
        let b = heap.lock();
        b.free.iter().filter(|block| heap.state(**block) == BlockState::Free).count() as u32 * BLOCK
    };
    fill(CHUNK * 8);
    while heap.trim_unused(|_, _| ()) {}
    assert!(waiting() >= CHUNK * 7, "nobody knows yet what the app needs");
    fill(CHUNK * 3);
    while heap.trim_unused(|_, _| ()) {}
    assert!((CHUNK * 2..CHUNK * 4).contains(&waiting()), "{}", waiting());
    let end = heap.lock().low;
    fill(CHUNK * 7);
    assert_eq!(heap.lock().low, end, "what went back is used again");
}

/// Threads go on while the sweep looks at what is alive.
#[test]
fn the_limit_counts_what_no_sweep_has_seen() {
    let heap = heap();
    let bump = Bump::default();
    let mut all = Vec::new();
    while all.len() < 40 << 10 {
        all.push(heap.alloc(&bump, 1024, Until::Full).unwrap());
    }
    bump.reset();
    for at in &all {
        heap.found().marks.set(*at);
        heap.found().mark_lines(*at, 1024);
    }
    let rubbish = heap.close(true);
    let fill = |until| std::iter::from_fn(|| heap.alloc(&bump, 1024, until)).count() * 1024;
    let more = fill(Until::Full);
    assert!((23 << 20..=24 << 20).contains(&more), "{more}");
    assert_eq!(heap.sweep(rubbish), 40 << 20);
    assert_eq!(heap.used(), (40 << 20) + more);
    assert!(fill(Until::Reserve) >= RESERVE - 2 * BLOCK as usize);
}

#[test]
fn the_step_follows_the_time_that_collections_take() {
    let heap = heap();
    let ms = Duration::from_millis;
    let wants_after = |bytes: usize| {
        heap.since.store(bytes, Relaxed);
        heap.wants_collection()
    };
    assert!(!wants_after(START_STEP - 1) && wants_after(START_STEP));
    heap.settle();
    assert!(!wants_after(LEAST_STEP - 1) && wants_after(LEAST_STEP));
    heap.adapt(ms(1), ms(10));
    assert!(!wants_after(LEAST_STEP) && wants_after(LEAST_STEP * 2));
    heap.adapt(ms(1), ms(100));
    assert!(!wants_after(LEAST_STEP) && wants_after(LEAST_STEP * 2), "2 percent of the time is fine");
    heap.adapt(ms(1), ms(1000));
    assert!(wants_after(LEAST_STEP));
    heap.adapt(ms(1), ms(10));
    heap.adapt(ms(10), ms(100));
    assert!(wants_after(LEAST_STEP), "a long pause leads to shorter ones");
}

/// Half of any address can look like a place in the middle of a large object.
#[test]
fn half_a_word_finds_a_large_object_only_at_its_start() {
    let heap = heap();
    let bump = Bump::default();
    let large = heap.alloc(&bump, 1 << 20, Until::Full).unwrap();
    let small = heap.alloc(&bump, 64, Until::Full).unwrap();
    assert_eq!([0, 12].map(|n| heap.find_by_half(large + n)), [Some(large); 2]);
    assert_eq!([4096, 500_000].map(|n| heap.find_by_half(large + n)), [None; 2]);
    assert_eq!([4096, 500_000].map(|n| heap.find_object(large + n)), [Some(large); 2]);
    assert_eq!(heap.find_by_half(small + 40), Some(small));
}
