//! A debugger stops a program, looks at it, changes it and lets it go on, over the Java Debug Wire Protocol.

use std::collections::VecDeque;
use std::io::{PipeReader, PipeWriter, Read, Write, pipe};
use std::path::PathBuf;

use bareapk_jit::Options as Jit;
use bareapk_vm::{Env, Options, Ref, Thrown, Vm};

mod common;
use common::{Printed, registry, session};

/// `EventKind`, `SuspendPolicy` and `StepDepth` of the protocol.
const STEP: u8 = 1;
const BREAK: u8 = 2;
const EXCEPTION: u8 = 4;
const PREPARE: u8 = 8;
const UNLOAD: u8 = 9;
const START: u8 = 90;
const END: u8 = 99;
const ALL: u8 = 2;
const INTO: u32 = 0;
const OVER: u32 = 1;
const OUT: u32 = 2;

/// Writes the data of a command.
#[derive(Default, Clone)]
struct Out(Vec<u8>);

impl Out {
    fn u8(mut self, v: u8) -> Out {
        self.0.push(v);
        self
    }
    fn u32(mut self, v: u32) -> Out {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn u64(mut self, v: u64) -> Out {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn text(self, v: &str) -> Out {
        let mut out = self.u32(v.len() as u32);
        out.0.extend(v.as_bytes());
        out
    }
    fn place(mut self, at: &Place) -> Out {
        self.0.push(1);
        self.u64(at.class).u64(at.method).u64(at.index)
    }
}

/// Reads the data of a reply or an event.
struct In(VecDeque<u8>);

impl In {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.0.pop_front().expect("the packet has enough data"))
    }
    fn u8(&mut self) -> u8 {
        self.take::<1>()[0]
    }
    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take())
    }
    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.take())
    }
    fn text(&mut self) -> String {
        let count = self.u32();
        String::from_utf8((0..count).map(|_| self.u8()).collect()).unwrap()
    }
    fn place(&mut self) -> Place {
        let _tag = self.u8();
        Place { class: self.u64(), method: self.u64(), index: self.u64() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Place {
    class: u64,
    method: u64,
    index: u64,
}

struct Event {
    kind: u8,
    request: u32,
    data: In,
}

/// The other side of the connection.
struct Client {
    from: PipeReader,
    to: PipeWriter,
    sent: u32,
    events: VecDeque<Event>,
}

impl Client {
    fn new(mut from: PipeReader, mut to: PipeWriter) -> Client {
        to.write_all(b"JDWP-Handshake").unwrap();
        let mut hello = [0; 14];
        from.read_exact(&mut hello).unwrap();
        assert_eq!(&hello, b"JDWP-Handshake");
        Client { from, to, sent: 0, events: VecDeque::new() }
    }

    fn packet(&mut self) -> (u32, u8, u16, In) {
        let mut head = [0; 11];
        self.from.read_exact(&mut head).unwrap();
        let word = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().unwrap());
        let mut data = vec![0; word(0) as usize - 11];
        self.from.read_exact(&mut data).unwrap();
        (word(4), head[8], u16::from_be_bytes([head[9], head[10]]), In(data.into()))
    }

    /// Reads one packet: a list of events, or a reply.
    fn read(&mut self) -> Option<(u32, u16, In)> {
        let (id, flags, code, mut data) = self.packet();
        if flags == 0x80 {
            return Some((id, code, data));
        }
        assert_eq!(code, 64 << 8 | 100, "a list of events");
        let (_policy, count) = (data.u8(), data.u32());
        assert_eq!(count, 1);
        self.events.push_back(Event { kind: data.u8(), request: data.u32(), data });
        None
    }

    fn try_ask(&mut self, set: u8, number: u8, data: Out) -> Result<In, u16> {
        self.sent += 1;
        let mut packet = (data.0.len() as u32 + 11).to_be_bytes().to_vec();
        packet.extend(self.sent.to_be_bytes());
        packet.extend([0, set, number]);
        packet.extend(data.0);
        self.to.write_all(&packet).unwrap();
        loop {
            if let Some((id, code, data)) = self.read() {
                assert_eq!(id, self.sent);
                return if code == 0 { Ok(data) } else { Err(code) };
            }
        }
    }

    fn ask(&mut self, set: u8, number: u8, data: Out) -> In {
        self.try_ask(set, number, data).unwrap_or_else(|code| panic!("{set}/{number}: error {code}"))
    }

    fn event(&mut self, kind: u8) -> Event {
        while self.events.is_empty() {
            assert!(self.read().is_none(), "no question is open");
        }
        let event = self.events.pop_front().unwrap();
        assert_eq!(event.kind, kind);
        event
    }

    /// Asks for events, with one condition.
    fn request(&mut self, kind: u8, condition: Out) -> u32 {
        let mut data = Out::default().u8(kind).u8(ALL).u32(1);
        data.0.extend(condition.0);
        self.ask(15, 1, data).u32()
    }

    fn clear(&mut self, kind: u8, request: u32) {
        self.ask(15, 2, Out::default().u8(kind).u32(request));
    }

    fn resume(&mut self) {
        self.ask(1, 9, Out::default());
    }

    /// Goes on until a step is done, and gives the place.
    fn step(&mut self, thread: u64, depth: u32) -> Place {
        // Kind 10: a thread, the size (a line), and the depth.
        let request = self.request(STEP, Out::default().u8(10).u64(thread).u32(1).u32(depth));
        self.resume();
        let mut event = self.event(STEP);
        assert_eq!((event.request, event.data.u64()), (request, thread));
        self.clear(STEP, request);
        event.data.place()
    }

    /// The numbers of the methods of a class by their names.
    fn method(&mut self, class: u64, name: &str) -> u64 {
        let mut all = self.ask(2, 5, Out::default().u64(class));
        for _ in 0..all.u32() {
            let (id, found, _descriptor, _flags) = (all.u64(), all.text(), all.text(), all.u32());
            if found == name {
                return id;
            }
        }
        panic!("no method {name}")
    }

    fn field(&mut self, class: u64, name: &str) -> u64 {
        let mut all = self.ask(2, 4, Out::default().u64(class));
        for _ in 0..all.u32() {
            let (id, found, _descriptor, _flags) = (all.u64(), all.text(), all.text(), all.u32());
            if found == name {
                return id;
            }
        }
        panic!("no field {name}")
    }

    /// The source line of a place.
    fn line(&mut self, at: Place) -> u32 {
        let mut table = self.ask(6, 1, Out::default().u64(at.class).u64(at.method));
        let (_start, _end, count) = (table.u64(), table.u64(), table.u32());
        let rows: Vec<(u64, u32)> = (0..count).map(|_| (table.u64(), table.u32())).collect();
        rows.iter().rev().find(|r| r.0 <= at.index).unwrap().1
    }

    /// The places of the activations of a thread with their numbers, the youngest first.
    fn frames(&mut self, thread: u64) -> Vec<(u64, Place)> {
        let mut all = self.ask(11, 6, Out::default().u64(thread).u32(0).u32(u32::MAX));
        (0..all.u32()).map(|_| (all.u64(), all.place())).collect()
    }

    /// The slot of a variable, from the names in the DEX file.
    fn slot(&mut self, at: Place, name: &str) -> u32 {
        let mut table = self.ask(6, 2, Out::default().u64(at.class).u64(at.method));
        let (_arguments, count) = (table.u32(), table.u32());
        for _ in 0..count {
            let (_start, found, _descriptor) = (table.u64(), table.text(), table.text());
            let (_length, slot) = (table.u32(), table.u32());
            if found == name {
                return slot;
            }
        }
        panic!("no variable {name}")
    }

    fn int_variable(&mut self, thread: u64, name: &str) -> i32 {
        let (frame, at) = self.frames(thread)[0];
        let slot = self.slot(at, name);
        let mut value = self.ask(16, 1, Out::default().u64(thread).u64(frame).u32(1).u32(slot).u8(b'I'));
        assert_eq!((value.u32(), value.u8()), (1, b'I'));
        value.u32() as i32
    }

    fn text(&mut self, string: u64) -> String {
        self.ask(10, 1, Out::default().u64(string)).text()
    }
}

/// The program and its folder, or None without a platform image.
fn places() -> Option<(PathBuf, PathBuf)> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let folder = target.join("fixtures/java");
    assert!(folder.join("Debugged.expected").exists(), "run `cargo xtask java-fixtures` first");
    Some((image, folder))
}

fn run_program(env: &Env) {
    let run = || {
        let boot: Ref =
            env.call_static("java/lang/BootClassLoader", "getInstance", "()Ljava/lang/BootClassLoader;", ())?;
        let loader = env.new_object(
            "dalvik/system/PathClassLoader",
            "(Ljava/lang/String;Ljava/lang/ClassLoader;)V",
            (env.new_string("/data/app/test/programs.dex")?, boot),
        )?;
        let class = env.find_class_in(loader, "Debugged")?;
        let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
        env.invoke::<()>(main, Ref::NULL, (env.new_string_array::<&str>(&[])?,))
    };
    run().unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
}

/// The class of an object, read from its private field through reflection and as JNI does.
fn read_class_word(env: &Env) -> Result<(), Thrown> {
    let object = env.new_string("text")?;
    let class = env.class_of(object).object();
    let name = env.new_string("shadow$_klass_")?;
    let above = env.find_class("java/lang/Object")?;
    let field: Ref = env.call(
        above.object(),
        "getDeclaredField",
        "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
        (name,),
    )?;
    env.call::<()>(field, "setAccessible", "(Z)V", (true,))?;
    let found: Ref = env.call(field, "get", "(Ljava/lang/Object;)Ljava/lang/Object;", (object,))?;
    assert_eq!(found, class);
    let word = env.find_field(above, "shadow$_klass_", "Ljava/lang/Class;", false).unwrap();
    let array = env.new_array_from(&[1, 2, 3])?;
    for one in [object, array, class] {
        assert_eq!(env.read_field(one, word), u64::from(env.class_of(one).object().offset()));
    }
    let lengths = env.find_field(env.class_of(object), "count", "I", false).unwrap();
    assert_eq!(env.read_field(object, lengths) >> 1, 4);
    let access = env.find_field(env.class_of(class), "accessFlags", "I", false).unwrap();
    assert_eq!(env.read_field(class, access) & 0x11, 0x11, "public and final");
    Ok(())
}

#[test]
fn a_debugger_stops_and_changes_a_program() {
    let Some((image, folder)) = places() else { return };
    let out = Printed::default();
    let mut options = Options::new(&image, session(&image, &folder, &out).unwrap());
    options.class_path = "/data/app/test/programs.dex".into();
    let env = Vm::start(options, registry()).unwrap();
    // Everything has machine code before the debugger comes.
    let _keeper = bareapk_jit::install(env.vm(), Jit::eager()).unwrap();
    run_program(&env);
    assert_eq!(out.text(), "33 33 3\non purpose\n");
    out.0.lock().unwrap().clear();
    read_class_word(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));

    let ((from_client, to_vm), (from_vm, to_client)) = (pipe().unwrap(), pipe().unwrap());
    let vm = env.vm().clone();
    let server = std::thread::spawn(move || vm.serve_debugger(from_client, to_client));
    let (ready, start) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || {
        let mut c = Client::new(from_vm, to_vm);
        c.event(START);
        assert_eq!(c.ask(1, 7, Out::default()).u32(), 8, "bytes of a number");
        // `jdb` begins with this one, without a condition.
        c.ask(15, 1, Out::default().u8(UNLOAD).u8(0).u32(0));
        // Kind 5: classes with a name like this one.
        c.request(PREPARE, Out::default().u8(5).text("Debugged"));
        ready.send(()).unwrap();
        look_around(&mut c);
        // The program goes on alone when the client leaves.
        c.ask(1, 6, Out::default());
    });
    env.blocking(|| start.recv().unwrap());
    // A new loader, so the class is another one, and its preparation tells the debugger.
    run_program(&env);
    env.blocking(|| client.join().unwrap());
    env.blocking(|| server.join().unwrap()).unwrap();
    assert!(!env.vm().has_debugger());
    // `a` was 100 in the first round, and the counter got another value.
    assert_eq!(out.text(), "133 133 5\non purpose\n");
    // Without a debugger the program is as before.
    out.0.lock().unwrap().clear();
    run_program(&env);
    assert_eq!(out.text(), "33 33 3\non purpose\n");
}

fn look_around(c: &mut Client) {
    let mut prepared = c.event(PREPARE);
    let (thread, _tag, class, name) =
        (prepared.data.u64(), prepared.data.u8(), prepared.data.u64(), prepared.data.text());
    assert_eq!(name, "LDebugged;");
    let (add, main) = (c.method(class, "add"), c.method(class, "main"));
    let start = Place { class, method: add, index: 0 };
    let line = c.line(start);
    // Kind 7: a place.
    let stop = c.request(BREAK, Out::default().u8(7).place(&start));
    let wrong = Out::default().u8(BREAK).u8(ALL).u32(1).u8(7).place(&Place { index: 1 << 20, ..start });
    assert_eq!(c.try_ask(15, 1, wrong).err(), Some(24), "an invalid location");
    c.resume();

    // At the start of the method, with its arguments.
    let mut event = c.event(BREAK);
    assert_eq!((event.request, event.data.u64(), event.data.place()), (stop, thread, start));
    let frames = c.frames(thread);
    assert_eq!((frames[0].1, frames[1].1.method), (start, main));
    let (outer, frame) = (frames[1], frames[0].0);
    assert_eq!(c.int_variable(thread, "a"), 0);
    let slot = c.slot(start, "b");
    let mut wide = c.ask(16, 1, Out::default().u64(thread).u64(frame).u32(1).u32(slot).u8(b'J'));
    assert_eq!((wide.u32(), wide.u8(), wide.u64()), (1, b'J', 10));

    // The object, one of its fields, and a method of it.
    let mut this = c.ask(16, 3, Out::default().u64(thread).u64(frame));
    let (tag, this) = (this.u8(), this.u64());
    assert_eq!(tag, b'L');
    let field = c.field(class, "name");
    let mut value = c.ask(9, 2, Out::default().u64(this).u32(1).u64(field));
    assert_eq!((value.u32(), value.u8()), (1, b's'));
    let name = value.u64();
    assert_eq!(c.text(name), "one");
    // `Object` has a field with the class of the object. A debugger reads it and cannot change it.
    let object = c.ask(3, 1, Out::default().u64(class)).u64();
    let of_class = c.field(object, "shadow$_klass_");
    let mut value = c.ask(9, 2, Out::default().u64(this).u32(1).u64(of_class));
    assert_eq!((value.u32(), value.u8()), (1, b'c'));
    let mirror = value.u64();
    let mut reflected = c.ask(17, 1, Out::default().u64(mirror));
    assert_eq!((reflected.u8(), reflected.u64()), (1, class));
    let change = Out::default().u64(this).u32(1).u64(of_class).u64(mirror);
    assert_eq!(c.try_ask(9, 3, change).err(), Some(25), "an invalid field");
    let to_string = c.method(class, "toString");
    let call = Out::default().u64(this).u64(thread).u64(class).u64(to_string).u32(0).u32(0);
    let mut answer = c.ask(9, 6, call);
    let (tag, text, _tag, thrown) = (answer.u8(), answer.u64(), answer.u8(), answer.u64());
    assert_eq!((tag, thrown, c.text(text)), (b's', 0, "Debugged one".to_owned()));
    let fail = c.method(class, "fail");
    let mut answer = c.ask(3, 3, Out::default().u64(class).u64(thread).u64(fail).u32(0).u32(0));
    let (_tag, _value, _tag2, thrown) = (answer.u8(), 0, answer.u8(), answer.u64());
    assert_ne!(thrown, 0, "the method throws");

    // Other values for a variable and a static field.
    let slot = c.slot(start, "a");
    c.ask(16, 2, Out::default().u64(thread).u64(frame).u32(1).u32(slot).u8(b'I').u32(100));
    let counter = c.field(class, "counter");
    c.ask(3, 2, Out::default().u64(class).u32(1).u64(counter).u32(5));

    // One line on, then out of the method, over the next call, and into one.
    let next = c.step(thread, OVER);
    assert_eq!((next.method, c.line(next)), (add, line + 1));
    assert_eq!(c.int_variable(thread, "sum"), 110);
    let back = c.step(thread, OUT);
    assert_eq!((back.method, c.line(back)), (main, c.line(outer.1)));
    c.clear(BREAK, stop);
    let head = c.step(thread, OVER);
    assert_eq!((head.method, c.line(head)), (main, c.line(back) - 1), "the head of the loop");
    let call = c.step(thread, OVER);
    assert_eq!(c.line(call), c.line(back));
    let inside = c.step(thread, INTO);
    assert_eq!((inside.method, c.line(inside)), (add, line));
    assert_eq!(c.int_variable(thread, "a"), 1);

    // An exception that the program handles. Kind 8: a class, or all, and which ones.
    c.request(EXCEPTION, Out::default().u8(8).u64(0).u8(1).u8(1));
    c.resume();
    let mut event = c.event(EXCEPTION);
    let (at, thrown, exception, handler) = {
        let _thread = event.data.u64();
        (event.data.place(), event.data.u8(), event.data.u64(), event.data.place())
    };
    assert_eq!((at.method, thrown, handler.method), (fail, b'L', main));
    let mut kind = c.ask(9, 1, Out::default().u64(exception));
    let (_tag, kind) = (kind.u8(), kind.u64());
    assert_eq!(c.ask(2, 1, Out::default().u64(kind)).text(), "Ljava/lang/IllegalStateException;");
    assert!(c.events.iter().all(|e| e.kind != END));
}

/// Runs the program while a trace goes on, and gives the file: the lines of its text, and thread, method and kind of each
/// event.
fn trace(env: &Env, samples: bool) -> (Vec<String>, Vec<(u16, u32, u32)>) {
    let run = || {
        let path = env.new_string("/tmp/debugged.trace")?;
        let start = "(Ljava/lang/String;IIZI)V";
        env.call_static::<()>(
            "dalvik/system/VMDebug",
            "startMethodTracing",
            start,
            (path, 0, 0, samples, 50),
        )?;
        let mode: i32 = env.call_static("dalvik/system/VMDebug", "getMethodTracingMode", "()I", ())?;
        assert_eq!(mode, if samples { 2 } else { 1 });
        run_program(env);
        env.call_static::<()>("dalvik/system/VMDebug", "stopMethodTracing", "()V", ())?;
        let bytes =
            env.call_static("libcore/io/IoUtils", "readFileAsByteArray", "(Ljava/lang/String;)[B", (path,))?;
        env.read_array::<i8>(bytes)
    };
    let file = run().unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
    let file: Vec<u8> = file.into_iter().map(|b| b as u8).collect();
    const END: &[u8] = b"*end\n";
    let end = file.windows(END.len()).position(|w| w == END).unwrap() + END.len();
    let data = &file[end..];
    assert_eq!((&data[..4], &data[4..8]), (&b"SLOW"[..], &[2, 0, 32, 0][..]));
    let events = data[32..].as_chunks::<10>().0.iter().map(|e| {
        let method = u32::from_le_bytes([e[2], e[3], e[4], e[5]]);
        (u16::from_le_bytes([e[0], e[1]]), method & !3, method & 3)
    });
    (String::from_utf8_lossy(&file[..end]).lines().map(String::from).collect(), events.collect())
}

#[test]
fn a_trace_has_all_calls() {
    let Some((image, folder)) = places() else { return };
    let out = Printed::default();
    let mut options = Options::new(&image, session(&image, &folder, &out).unwrap());
    options.class_path = "/data/app/test/programs.dex".into();
    let env = Vm::start(options, registry()).unwrap();
    let _keeper = bareapk_jit::install(env.vm(), Jit::eager()).unwrap();
    run_program(&env);
    let (text, events) = trace(&env, false);
    assert_eq!(text[..2], ["*version", "2"]);
    let thread = text.iter().find_map(|l| l.strip_suffix("\tmain")?.parse::<u16>().ok()).unwrap();
    let number = |name: &str| {
        let line = text.iter().find(|l| l.contains(&format!("\tDebugged\t{name}\t")));
        let line = line.unwrap_or_else(|| panic!("no {name} in {text:#?}"));
        u32::from_str_radix(line.split('\t').next().unwrap().trim_start_matches("0x"), 16).unwrap()
    };
    let (main, add) = (number("main"), number("add"));
    // Each end belongs to the youngest call, and `main` calls `add` three times.
    let (mut stack, mut calls) = (Vec::new(), 0);
    for (_, method, kind) in events.iter().filter(|e| e.0 == thread) {
        if *kind == 0 {
            calls += u32::from(*method == add && stack.last() == Some(&main));
            stack.push(*method);
        } else {
            // Calls that began before the trace end in it too.
            assert!(stack.pop().is_none_or(|m| m == *method));
        }
    }
    assert_eq!(calls, 3);
    // Machine code runs again, and samples are enough to see something.
    let (text, _) = trace(&env, true);
    assert!(text.contains(&"clock=wall".to_owned()));
}
