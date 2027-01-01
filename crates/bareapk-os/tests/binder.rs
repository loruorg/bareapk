//! Calls between the processes of an app.

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, OnceLock, mpsc};
use std::thread::ThreadId;
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::binder::{Binder, Failure, Handle, Incoming, MANAGER, Message, ONE_WAY, Object, Side};
use bareapk_os::{Child, ChildEnd, Os};
use common::{Session, session};
use parking_lot::Mutex;

type Function = Box<dyn Fn(&Binder, Incoming) -> Result<Message, i32> + Send + Sync>;

/// A process whose objects are functions.
#[derive(Default)]
struct Objects {
    binder: OnceLock<Arc<Binder>>,
    functions: BTreeMap<u64, Function>,
    kept: Mutex<Vec<(&'static str, u64)>>,
    threads: Mutex<Vec<String>>,
    has_no_threads: AtomicBool,
    /// What the process has answered, and how much it had heard in `kept` by then.
    answered: Mutex<Vec<(Message, usize)>>,
}

impl Side for Objects {
    fn start_thread(&self, name: &str, work: Box<dyn FnOnce() + Send>) -> bool {
        if self.has_no_threads.load(Ordering::SeqCst) {
            return false;
        }
        self.threads.lock().push(name.to_owned());
        std::thread::Builder::new().name(name.to_owned()).spawn(work).is_ok()
    }

    fn call(&self, call: Incoming) -> Result<Message, i32> {
        self.functions[&call.object](self.binder.get().unwrap(), call)
    }

    fn answered(&self, answer: Message) {
        // The transport holds no lock here, so it can be used.
        let _ = self.binder.get().unwrap().is_alive(MANAGER);
        let heard = self.kept.lock().len();
        self.answered.lock().push((answer, heard));
    }

    fn host_object(&self, object: u64) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        (object == 99).then(|| Arc::new(format!("canvas of {}", self.binder.get().unwrap().pid())) as _)
    }

    fn keep(&self, object: u64) {
        self.kept.lock().push(("keep", object));
    }

    fn release(&self, object: u64) {
        self.kept.lock().push(("release", object));
    }

    fn died(&self, cookie: u64) {
        self.kept.lock().push(("died", cookie));
    }
}

struct Process {
    os: Arc<Os>,
    objects: Arc<Objects>,
    binder: Arc<Binder>,
    _end: Option<ChildEnd>,
}

impl Process {
    fn new(os: Arc<Os>, end: Option<ChildEnd>, functions: Vec<(u64, Function)>) -> Process {
        let objects = Arc::new(Objects { functions: functions.into_iter().collect(), ..Objects::default() });
        let binder = os.open_binder(objects.clone()).unwrap();
        assert!(objects.binder.set(binder.clone()).is_ok());
        Process { os, objects, binder, _end: end }
    }

    /// Waits until the process has heard something.
    fn hears(&self, what: (&str, u64)) {
        for _ in 0..5000 {
            if self.objects.kept.lock().contains(&what) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("{what:?} is missing in {:?}", self.objects.kept.lock());
    }
}

fn function(f: impl Fn(&Binder, Incoming) -> Result<Message, i32> + Send + Sync + 'static) -> Function {
    Box::new(f)
}

fn bytes(bytes: &[u8]) -> Message {
    Message { bytes: bytes.to_vec(), objects: vec![] }
}

fn with(objects: &[Object]) -> Message {
    let objects: Vec<_> = objects.iter().enumerate().map(|(i, object)| (8 * i, *object)).collect();
    Message { bytes: vec![0; 8 * objects.len()], objects }
}

/// The app with an object that others find, and a second process.
fn pair(first: Vec<(u64, Function)>, second: Vec<(u64, Function)>) -> (Session, Process, Process) {
    let app = session();
    let first = Process::new(app.os.clone(), None, first);
    assert!(first.binder.become_manager(1));
    let second = beside(&first, second);
    (app, first, second)
}

fn beside(app: &Process, functions: Vec<(u64, Function)>) -> Process {
    let (os, end) = app.os.child(Child { folder: "/".into(), ..Child::default() }).unwrap();
    Process::new(os, Some(end), functions)
}

fn handle(message: &Message, at: usize) -> Handle {
    match message.objects[at].1 {
        Object::Handle(handle) => handle,
        other => panic!("{other:?} is no handle"),
    }
}

#[test]
fn a_call_carries_objects_and_files() {
    let first = vec![(
        1,
        function(|me, call| {
            assert_eq!((call.code, call.flags, &call.data.bytes[..4]), (7, 0, &[0; 4][..]));
            let [(0, Object::Handle(theirs)), (8, Object::File(file)), (16, Object::Own(1))] =
                call.data.objects[..]
            else {
                panic!("{:?}", call.data.objects)
            };
            assert_eq!(me.call(theirs, 1, 0, &bytes(b"ping")).unwrap().bytes, b"pong");
            let answer = Message {
                bytes: format!("{} {} {file}", call.pid, call.uid).into_bytes(),
                objects: vec![(0, Object::Handle(theirs)), (8, Object::Own(2)), (16, Object::File(file))],
            };
            me.release(theirs);
            Ok(answer)
        }),
    )];
    let second =
        vec![(5, function(|_, call| Ok(bytes(if call.data.bytes == b"ping" { b"pong" } else { b"" }))))];
    let (_app, first, second) = pair(first, second);
    let (read, write) = second.os.pipe2(O_CLOEXEC).unwrap();
    let data = with(&[Object::Own(5), Object::File(write), Object::Handle(MANAGER)]);
    let answer = second.binder.call(MANAGER, 7, 0, &data);
    // The first one has given its handle back before the answer took it, so there is no answer.
    assert_eq!(answer, Err(Failure::Unknown));
    second.hears(("release", 5));
    let _ = (first, read);
}

#[test]
fn answers_bring_handles_that_stay() {
    let first = vec![
        (1, function(|_, _| Ok(with(&[Object::Own(2), Object::Own(2), Object::Own(1)])))),
        (2, function(|_, call| Ok(bytes(&call.code.to_le_bytes())))),
    ];
    let (_app, first, second) = pair(first, vec![]);
    let answer = second.binder.call(MANAGER, 0, 0, &Message::default()).unwrap();
    assert_eq!(answer.objects[2].1, Object::Handle(MANAGER));
    let two = handle(&answer, 0);
    assert_eq!((two, handle(&answer, 1)), (Handle(1), Handle(1)));
    assert_eq!(second.binder.call(two, 9, 0, &Message::default()).unwrap().bytes, 9u32.to_le_bytes());
    // A third process gets it from the second one.
    let third = beside(
        &first,
        vec![(3, function(|me, call| me.call(handle(&call.data, 0), 4, 0, &bytes(b"")).map_err(|_| 1)))],
    );
    assert!(!third.binder.become_manager(3));
    second.binder.release(two);
    assert_eq!(second.binder.call(two, 8, 0, &Message::default()).unwrap().bytes, 8u32.to_le_bytes());
    assert_eq!(*first.objects.kept.lock(), [("keep", 1), ("keep", 2)]);
    second.binder.release(two);
    first.hears(("release", 2));
    assert_eq!(second.binder.call(two, 8, 0, &Message::default()), Err(Failure::Unknown));
    // It is new for the others when it comes again.
    let again = second.binder.call(MANAGER, 0, 0, &Message::default()).unwrap();
    assert_eq!(
        (handle(&again, 0), first.objects.kept.lock().last().copied()),
        (Handle(1), Some(("keep", 2)))
    );
}

#[test]
fn files_are_open_in_both_processes() {
    let first = vec![(
        1,
        function(|me, call| {
            let [(_, Object::File(file))] = call.data.objects[..] else { panic!("no file") };
            let os = OS.get().unwrap();
            assert_eq!(os.write(file, b"rose").unwrap(), 4);
            let _ = me;
            Ok(with(&[Object::File(file)]))
        }),
    )];
    static OS: OnceLock<Arc<Os>> = OnceLock::new();
    let (app, _first, second) = pair(first, vec![]);
    assert!(OS.set(app.os.clone()).is_ok());
    let (read, write) = second.os.pipe2(O_CLOEXEC).unwrap();
    let answer = second.binder.call(MANAGER, 0, 0, &with(&[Object::File(write)])).unwrap();
    let [(_, Object::File(back))] = answer.objects[..] else { panic!("no file") };
    assert_ne!(back, write);
    let mut text = [0; 8];
    assert_eq!((second.os.read(read, &mut text), &text[..4]), (Ok(4), &b"rose"[..]));
    second.os.write(back, b"!").unwrap();
    assert_eq!(second.os.read(read, &mut text), Ok(1));
    assert_eq!(second.binder.call(MANAGER, 0, 0, &with(&[Object::File(500)])), Err(Failure::Unknown));
}

#[test]
fn an_answer_stays_with_its_process_until_it_is_carried() {
    let says = Arc::new(Mutex::new(vec![]));
    let (answer, (begun, begins)) = (says.clone(), mpsc::channel());
    let begun = Mutex::new(begun);
    let first = vec![(
        1,
        function(move |_, call| match call.code {
            1 => Err(-1),
            2 => {
                begun.lock().send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                Ok(bytes(b"too late"))
            }
            3 => panic!("this panic belongs to the test"),
            _ => Ok(with(&answer.lock())),
        }),
    )];
    let (_app, first, second) = pair(first, vec![]);
    let third = beside(&first, vec![]);
    let ask = |code| second.binder.call(MANAGER, code, 0, &Message::default());
    // The caller can be faster than the thread that has answered.
    let hears = |count: usize| {
        for _ in 0..5000 {
            if first.objects.answered.lock().len() >= count {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let all = first.objects.answered.lock();
        assert_eq!(all.len(), count);
        all[count - 1].clone()
    };
    let (read, write) = first.os.pipe2(O_CLOEXEC).unwrap();
    *says.lock() = vec![Object::Own(2), Object::File(write)];
    let got = ask(0).unwrap();
    // The process has heard that others have its objects, the manager and this one, before it lets go.
    assert_eq!(hears(1), (with(&[Object::Own(2), Object::File(write)]), 2));
    // Its file is still its own. When both have closed it, nobody has it.
    let [(_, Object::Handle(two)), (_, Object::File(theirs))] = got.objects[..] else { panic!("{got:?}") };
    first.os.close(write).unwrap();
    assert_eq!(second.os.write(theirs, b"rose"), Ok(4));
    second.os.close(theirs).unwrap();
    let mut text = [0; 8];
    assert_eq!((first.os.read(read, &mut text), first.os.read(read, &mut text)), (Ok(4), Ok(0)));
    // Also when nobody gets it: a file that is closed, and a one-way call.
    assert_eq!(ask(0), Err(Failure::Unknown));
    assert_eq!(hears(2).0, with(&[Object::Own(2), Object::File(write)]));
    *says.lock() = vec![Object::Own(3)];
    second.binder.call(MANAGER, 0, ONE_WAY, &Message::default()).unwrap();
    assert_eq!(hears(3).0, with(&[Object::Own(3)]));
    first.hears(("release", 3));
    // No answer, nothing to carry.
    assert_eq!((ask(1), ask(3)), (Err(Failure::Status(-1)), Err(Failure::Dead)));
    assert_eq!(hears(3).0, with(&[Object::Own(3)]));
    // The caller is gone.
    let late = std::thread::spawn({
        let binder = third.binder.clone();
        move || binder.call(MANAGER, 2, 0, &Message::default())
    });
    begins.recv().unwrap();
    third.os.stop_threads();
    assert_eq!(late.join().unwrap(), Err(Failure::Dead));
    assert_eq!(hears(4).0, bytes(b"too late"));
    second.binder.release(two);
    first.hears(("release", 2));
}

#[test]
fn an_object_on_its_way_home_stays() {
    // The second process sends the object back and forgets it, before the first one has read the message.
    static KEPT: OnceLock<Arc<Objects>> = OnceLock::new();
    static SEEN: Mutex<Vec<(u32, bool)>> = Mutex::new(vec![]);
    let (go, goes) = mpsc::channel::<()>();
    let goes = Mutex::new(goes);
    let first = vec![
        (1, function(|_, _| Ok(with(&[Object::Own(2), Object::Own(3)])))),
        (
            3,
            function(move |_, call| {
                let _ = goes.lock().recv();
                let is_gone = KEPT.get().unwrap().kept.lock().contains(&("release", 2));
                assert!(call.code == 0 || call.data.objects[0].1 == Object::Own(2));
                SEEN.lock().push((call.code, is_gone));
                Ok(Message::default())
            }),
        ),
    ];
    let (_app, first, second) = pair(first, vec![]);
    assert!(KEPT.set(first.objects.clone()).is_ok());
    let all = second.binder.call(MANAGER, 0, 0, &Message::default()).unwrap();
    let (two, three) = (handle(&all, 0), handle(&all, 1));
    // The first call keeps the object busy, so the second one waits.
    second.binder.call(three, 0, ONE_WAY, &Message::default()).unwrap();
    second.binder.call(three, 1, ONE_WAY, &with(&[Object::Handle(two)])).unwrap();
    second.binder.release(two);
    for _ in 0..2 {
        go.send(()).unwrap();
    }
    first.hears(("release", 2));
    assert_eq!(*SEEN.lock(), [(0, false), (1, false)]);
}

#[test]
fn another_process_takes_a_host_object_as_it_is() {
    let (_app, first, second) =
        pair(vec![(1, function(|_, _| Ok(with(&[Object::Own(99), Object::Own(1)]))))], vec![]);
    let got = second.binder.call(MANAGER, 0, 0, &Message::default()).unwrap();
    let canvas = second.binder.host_object(handle(&got, 0)).unwrap().downcast::<String>().unwrap();
    assert_eq!(*canvas, format!("canvas of {}", first.binder.pid()));
    assert!(second.binder.host_object(MANAGER).is_none() && second.binder.host_object(Handle(7)).is_none());
    // A third process has it from the second one, and it still comes from the first.
    let third = beside(&first, vec![]);
    let packed = second.binder.pack(&with(&[Object::Handle(handle(&got, 0))])).unwrap();
    let passed = third.binder.unpack(packed, |message| message).unwrap();
    let again = third.binder.host_object(handle(&passed, 0)).unwrap().downcast::<String>().unwrap();
    assert_eq!(again, canvas);
    first.os.stop_threads();
    assert!(second.binder.host_object(handle(&got, 0)).is_none());
}

#[test]
fn a_packed_message_waits_for_its_process() {
    let echo = || (2, function(|_, call| Ok(bytes(&call.code.to_le_bytes()))));
    let (_app, first, second) = pair(vec![echo()], vec![]);
    let (read, write) = first.os.pipe2(O_CLOEXEC).unwrap();
    let message = with(&[Object::Own(2), Object::File(write), Object::Own(2)]);
    let all: Vec<_> = (0..3).map(|_| first.binder.pack(&message).unwrap()).collect();
    first.os.close(write).unwrap();
    assert_eq!(first.binder.pack(&message).err(), Some(Failure::Unknown));
    let [one, two, three] = <[_; 3]>::try_from(all).unwrap_or_else(|_| panic!("not three"));
    // A process that has started since then.
    let third = beside(&first, vec![]);
    let got = third.binder.unpack(one, |message| message).unwrap();
    let [(0, Object::Handle(theirs)), (8, Object::File(file)), (16, Object::Handle(again))] = got.objects[..]
    else {
        panic!("{:?}", got.objects)
    };
    assert_eq!(theirs, again);
    assert_eq!(third.binder.call(theirs, 9, 0, &Message::default()).unwrap().bytes, 9u32.to_le_bytes());
    assert_eq!(third.os.write(file, b"rose"), Ok(4));
    // The process from which it came has its own objects again.
    let home = first.binder.unpack(two, |message| message).unwrap();
    let [(_, Object::Own(2)), (_, Object::File(own)), _] = home.objects[..] else { panic!("{home:?}") };
    first.os.close(own).unwrap();
    third.os.close(file).unwrap();
    // One that nobody wants has a file, too.
    let mut text = [0; 8];
    assert_eq!(first.os.read(read, &mut text), Ok(4));
    drop(three);
    assert_eq!(first.os.read(read, &mut text), Ok(0));
    for handle in [theirs, again] {
        assert!(!first.objects.kept.lock().contains(&("release", 2)));
        third.binder.release(handle);
    }
    first.hears(("release", 2));
    let _ = second;
}

#[test]
fn the_thread_that_waits_is_called_back() {
    static SEEN: Mutex<Vec<(i32, ThreadId)>> = Mutex::new(vec![]);
    // Each one calls the other with a number that is one less.
    let step = |me: &Binder, call: Incoming| {
        SEEN.lock().push((me.pid(), std::thread::current().id()));
        let left = call.data.bytes[0];
        if left == 0 {
            return Ok(bytes(b"end"));
        }
        let mut data = with(&[Object::Own(1)]);
        data.bytes[0] = left - 1;
        me.call(handle(&call.data, 0), 0, 0, &data).map_err(|_| 1)
    };
    let (_app, first, second) = pair(vec![(1, function(step))], vec![(1, function(step))]);
    let mut data = with(&[Object::Own(1)]);
    data.bytes[0] = 9;
    assert_eq!(second.binder.call(MANAGER, 0, 0, &data).unwrap().bytes, b"end");
    let seen = SEEN.lock().clone();
    let of = |pid: i32| seen.iter().filter(move |(p, _)| *p == pid).map(|(_, thread)| *thread);
    assert_eq!((seen.len(), of(first.binder.pid()).count()), (10, 5));
    assert!(of(second.binder.pid()).all(|thread| thread == std::thread::current().id()));
    let one = of(first.binder.pid()).next().unwrap();
    assert!(of(first.binder.pid()).all(|thread| thread == one));
    assert_eq!(first.objects.threads.lock()[0], format!("Binder:{}_1", first.binder.pid()));
}

#[test]
fn one_way_calls_keep_their_order() {
    static HEARD: Mutex<Vec<(u64, u8, i32)>> = Mutex::new(vec![]);
    static RUNNING: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
    let hear = |_: &Binder, call: Incoming| {
        let running = &RUNNING[call.object as usize - 2];
        assert_eq!(running.fetch_add(1, Ordering::SeqCst), 0, "two calls for one object at once");
        std::thread::sleep(Duration::from_micros(300));
        HEARD.lock().push((call.object, call.data.bytes[0], call.pid));
        running.fetch_sub(1, Ordering::SeqCst);
        Ok(Message::default())
    };
    let first = vec![
        (1, function(|_, _| Ok(with(&[Object::Own(2), Object::Own(3)])))),
        (2, function(hear)),
        (3, function(hear)),
    ];
    let (_app, _first, second) = pair(first, vec![]);
    let both = second.binder.call(MANAGER, 0, 0, &Message::default()).unwrap();
    for i in 0..100 {
        for at in 0..2 {
            second.binder.call(handle(&both, at), 0, ONE_WAY, &bytes(&[i])).unwrap();
        }
    }
    for _ in 0..5000 {
        if HEARD.lock().len() == 200 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let heard = HEARD.lock();
    for object in [2, 3] {
        let order: Vec<u8> = heard.iter().filter(|h| h.0 == object).map(|h| h.1).collect();
        assert_eq!(order, (0..100).collect::<Vec<u8>>());
    }
    assert!(heard.iter().all(|h| h.2 == 0));
}

/// Nothing else shows that a process has something to do, because the sender goes on and the receiver sleeps.
#[test]
fn one_way_calls_are_seen_until_they_are_done() {
    let (go, gate) = mpsc::channel();
    let gate = Mutex::new(gate);
    let works = function(move |_, _| {
        let _ = gate.lock().recv();
        Ok(Message::default())
    });
    let (_app, first, second) = pair(vec![(1, works)], vec![]);
    let tell = || second.binder.call(MANAGER, 0, ONE_WAY, &Message::default()).unwrap();
    assert!(!first.binder.has_one_way_calls());
    // The second one waits for the first.
    tell();
    tell();
    assert!(first.binder.has_one_way_calls() && second.binder.has_one_way_calls());
    go.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(second.binder.has_one_way_calls());
    go.send(()).unwrap();
    let is_done = || {
        (0..5000).any(|_| {
            std::thread::sleep(Duration::from_millis(1));
            !second.binder.has_one_way_calls()
        })
    };
    assert!(is_done());
    // Nobody waits for what an ended process was told.
    tell();
    assert!(second.binder.has_one_way_calls());
    first.os.stop_threads();
    assert!(!second.binder.has_one_way_calls());
}

#[test]
fn what_somebody_has_said_stays_after_the_end() {
    let (open, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let first = vec![(
        1,
        function(move |_, _| {
            gate.lock().recv().unwrap();
            Ok(Message::default())
        }),
    )];
    let (_app, first, second) = pair(first, vec![]);
    let pid = second.binder.pid();
    assert!(!first.binder.is_called_by(pid));
    (0..2).for_each(|_| _ = second.binder.call(MANAGER, 0, ONE_WAY, &Message::default()).unwrap());
    assert!(first.binder.is_called_by(pid) && !second.binder.is_called_by(first.binder.pid()));
    drop(second);
    open.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(first.binder.is_called_by(pid), "the other call waits");
    open.send(()).unwrap();
    for _ in 0..5000 {
        if !first.binder.is_called_by(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the calls do not end");
}

#[test]
fn others_hear_of_an_end() {
    let (begun, begins) = mpsc::channel();
    let begun = Mutex::new(begun);
    let first =
        vec![(1, function(|_, call| Ok(with(&[call.data.objects.first().map_or(Object::Own(1), |o| o.1)]))))];
    let second = vec![(
        4,
        function(move |_, _| {
            begun.lock().send(()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            Ok(bytes(b"too late"))
        }),
    )];
    let (_app, first, second) = pair(first, second);
    // The first one gets the object of the second.
    let taken = Arc::new(Mutex::new(None));
    let third = beside(&first, vec![]);
    let echo = second.binder.call(MANAGER, 0, 0, &with(&[Object::Own(4)])).unwrap();
    assert_eq!(echo.objects[0].1, Object::Own(4));
    let theirs = Handle(1);
    first.binder.link_to_death(theirs, 77).unwrap();
    first.binder.link_to_death(theirs, 78).unwrap();
    assert!(first.binder.unlink_to_death(theirs, 78) && !first.binder.unlink_to_death(theirs, 78));
    let caller = std::thread::spawn({
        let (binder, taken) = (first.binder.clone(), taken.clone());
        move || *taken.lock() = Some(binder.call(theirs, 0, 0, &Message::default()))
    });
    begins.recv().unwrap();
    assert!(first.binder.is_alive(theirs));
    second.os.stop_threads();
    caller.join().unwrap();
    assert_eq!(*taken.lock(), Some(Err(Failure::Dead)));
    first.hears(("died", 77));
    assert!(!first.binder.is_alive(theirs) && !first.binder.unlink_to_death(theirs, 77));
    assert_eq!(first.binder.call(theirs, 0, 0, &Message::default()), Err(Failure::Dead));
    assert_eq!(second.binder.call(MANAGER, 0, 0, &Message::default()), Err(Failure::Dead));
    first.binder.link_to_death(theirs, 79).unwrap();
    first.hears(("died", 79));
    assert!(!first.objects.kept.lock().contains(&("died", 78)));
    // Without the manager, nobody finds anything.
    first.os.stop_threads();
    assert_eq!(third.binder.call(MANAGER, 0, 0, &Message::default()), Err(Failure::Dead));
    assert!(third.os.open_binder(third.objects.clone()).is_none());
}

#[test]
fn single_objects_end_before_their_process() {
    let (begun, begins) = mpsc::channel();
    let (begun, end) = (Mutex::new(begun), mpsc::channel());
    let waits = Mutex::new(end.1);
    let slow = function(move |_, _| {
        begun.lock().send(()).unwrap();
        waits.lock().recv().unwrap();
        Ok(bytes(b"too late"))
    });
    let good = function(|_, _| Ok(bytes(b"good")));
    let (_app, first, second) = pair(vec![(1, function(|_, _| Ok(bytes(b""))))], vec![(4, slow), (5, good)]);
    second.binder.call(MANAGER, 0, 0, &with(&[Object::Own(4), Object::Own(5)])).unwrap();
    let (slow, good) = (Handle(1), Handle(2));
    first.binder.link_to_death(slow, 77).unwrap();
    first.binder.link_to_death(good, 78).unwrap();
    let caller = std::thread::spawn({
        let binder = first.binder.clone();
        move || binder.call(slow, 0, 0, &Message::default())
    });
    begins.recv().unwrap();
    second.binder.end_objects(&[4, 6]);
    // The one that waits hears it, although the object still works.
    assert_eq!(caller.join().unwrap(), Err(Failure::Dead));
    end.0.send(()).unwrap();
    first.hears(("died", 77));
    assert!(!first.binder.is_alive(slow) && first.binder.is_alive(good));
    assert_eq!(first.binder.call(slow, 0, 0, &Message::default()), Err(Failure::Dead));
    assert_eq!(first.binder.call(good, 0, 0, &Message::default()), Ok(bytes(b"good")));
    assert!(!first.objects.kept.lock().contains(&("died", 78)));
}

#[test]
fn a_process_has_room_and_threads_for_some_calls() {
    let all = Arc::new(Barrier::new(16));
    let meet = all.clone();
    let first = vec![(
        1,
        function(move |_, call| {
            match call.code {
                1 => drop(meet.wait()),
                2 => return Err(-22),
                3 => panic!("this panic belongs to the test"),
                _ => {}
            }
            Ok(Message::default())
        }),
    )];
    let (_app, first, second) = pair(first, vec![]);
    let call =
        |code, size| second.binder.call(MANAGER, code, 0, &bytes(&vec![1; size])).map(|m| m.bytes.len());
    assert_eq!((call(0, 1_000_000), call(0, 1_100_000)), (Ok(0), Err(Failure::TooLarge)));
    let one_way = second.binder.call(MANAGER, 0, ONE_WAY, &bytes(&vec![1; 600_000]));
    assert_eq!((one_way, call(2, 0)), (Err(Failure::TooLarge), Err(Failure::Status(-22))));
    // Fifteen calls run at once.
    std::thread::scope(|s| {
        let calls: Vec<_> = (0..15).map(|_| s.spawn(|| call(1, 60_000))).collect();
        all.wait();
        assert!(calls.into_iter().all(|c| c.join().unwrap() == Ok(0)));
    });
    assert_eq!(call(0, 1_000_000), Ok(0));
    assert_eq!(first.objects.threads.lock().len(), 15);
    assert_eq!(call(3, 0), Err(Failure::Dead));
    assert_eq!(call(0, 0), Ok(0));
    // A process without a thread says so.
    let third = beside(&first, vec![(1, function(|_, _| Ok(Message::default())))]);
    third.objects.has_no_threads.store(true, Ordering::SeqCst);
    let fourth = beside(&first, vec![]);
    let (_app, manager, user) = pair(vec![(1, function(|_, _| Ok(Message::default())))], vec![]);
    manager.objects.has_no_threads.store(true, Ordering::SeqCst);
    assert_eq!(user.binder.call(MANAGER, 0, 0, &Message::default()), Err(Failure::NoThread));
    manager.objects.has_no_threads.store(false, Ordering::SeqCst);
    assert_eq!(user.binder.call(MANAGER, 0, 0, &Message::default()), Ok(Message::default()));
    let _ = (third, fourth);
}
