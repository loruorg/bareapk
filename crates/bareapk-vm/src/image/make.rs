//! Makes a start image: links the platform's classes, runs the static initializers that do the same in each session, and
//! writes the memory of that runtime to a file.
//!
//! An initializer that calls a native method without the mark [`ahead`](crate::ClassNatives::ahead) stops there, and
//! nothing of it may stay. So the work starts again without that class and without all that needed it, until a round has no
//! such call.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};

use super::aside::Aside;
use super::format::{self, Key, Kind, Refused};
use super::journal::{Journal, is_direct_buffer};
use super::key;
use super::roots::Roots;
use super::steps::Step;
use super::{AGAIN, table};
use crate::class::at::{At, Many};
use crate::class::loader::{descriptor_of, hash_of};
use crate::class::{Class, Method, dotted, flag, mutf8_str};
use crate::compiled::ahead::{self, Digest32, Part};
use crate::mem::check::holders;
use crate::mem::collect::Extent;
use crate::mem::mark::object_size;
use crate::mem::space::{APP_OBJECTS, HEAP_START, META_START, STARTS_START};
use crate::mem::sys;
use crate::natives::proxy::Proxy;
use crate::object::{CLASS_WORD, LOCK_WORD, Ref};
use crate::registry::{NativeCode, Registry};
use crate::vm::{Memory, Options, StartError, StartImages};
use crate::{Env, Thrown, Vm};

/// The state of a runtime that makes a start image.
#[derive(Default)]
pub(crate) struct Maker {
    /// Classes that stay without their first values, by descriptor, and steps that sessions do, by name. The text says why.
    refused: Mutex<BTreeMap<Vec<u8>, String>>,
    /// The classes whose static initializers run now, the oldest first.
    running: Mutex<Vec<&'static Class>>,
    /// The step that runs now, and those that are done.
    step: Mutex<Option<&'static str>>,
    steps_done: Mutex<Vec<&'static str>>,
    pub journal: Journal,
    pub(super) aside: Aside,
    /// The object that stands for the current thread.
    thread: AtomicU32,
    /// Nothing on the stack of the maker counts, because it names all objects that it still needs.
    pub ignores_stack: AtomicBool,
    proxies: Mutex<Vec<Proxy>>,
    /// Natives without a mark with the classes that call them, if this only looks for such calls.
    survey: Option<Mutex<BTreeMap<String, BTreeSet<String>>>>,
}

impl Maker {
    fn refuse_running(&self, why: &str) {
        let mut refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
        for class in self.running.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            refused.entry(class.desc().to_vec()).or_insert_with(|| why.to_owned());
        }
        if let Some(step) = *self.step.lock().unwrap_or_else(|e| e.into_inner()) {
            refused.entry(step.into()).or_insert_with(|| why.to_owned());
        }
    }

    /// Notes that a step starts. False if it did not work in an earlier round.
    pub(super) fn begin_step(&self, step: &Step) -> bool {
        let refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
        let may_run = !refused.contains_key(step.name.as_bytes());
        *self.step.lock().unwrap_or_else(|e| e.into_inner()) = may_run.then_some(step.name);
        may_run
    }

    /// Notes that it has ended. `failed` has its exception.
    pub(super) fn end_step(&self, failed: Option<&str>) {
        if let Some(why) = failed {
            self.refuse_running(why);
        }
        let done = self.step.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.steps_done.lock().unwrap_or_else(|e| e.into_inner()).extend(done.filter(|_| failed.is_none()));
    }

    /// Notes that a static initializer starts. The error says why it must not.
    pub fn enter(&self, class: &'static Class, is_aside: bool) -> Result<(), String> {
        let on_the_way = self.aside.note_start(class);
        if !on_the_way && self.refused.lock().unwrap_or_else(|e| e.into_inner()).contains_key(class.desc()) {
            let why = format!("needs {}", class.name());
            self.refuse_running(&why);
            return Err(why);
        }
        if is_aside {
            self.aside.begin(class);
        }
        self.running.lock().unwrap_or_else(|e| e.into_inner()).push(class);
        Ok(())
    }

    pub fn note_proxy(&self, proxy: Proxy) {
        self.proxies.lock().unwrap_or_else(|e| e.into_inner()).push(proxy);
    }

    fn proxies(&self) -> Vec<Proxy> {
        self.proxies.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The objects that a session needs to do the noted calls again and to connect the proxies. Nothing else may name them, so
    /// the collector asks for them here.
    pub fn objects(&self, vm: &Vm) -> Vec<u32> {
        let mut all = self.journal.objects(vm);
        all.extend(self.proxies().iter().flat_map(|p| [p.methods.offset(), p.throws.offset()]));
        all
    }

    /// True if natives without a mark run too, and [`note_call`](Self::note_call) wants to know them.
    pub fn surveys(&self) -> bool {
        self.survey.is_some()
    }

    pub fn note_call(&self, native: &Method) {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let class = running.last().map_or("no initializer".into(), |c| c.name());
        if let Some(survey) = &self.survey {
            let mut survey = survey.lock().unwrap_or_else(|e| e.into_inner());
            survey.entry(native.full_name()).or_default().insert(class);
        }
    }

    /// The class whose static initializer runs now.
    fn youngest(&self) -> Option<&'static Class> {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).last().copied()
    }

    /// True while a class starts that starts again in each session. Whatever it sees now is not for long.
    fn starts_again(&self) -> bool {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        running.iter().any(|c| AGAIN.iter().any(|name| descriptor_of(name) == c.desc()))
    }

    /// Notes that the youngest static initializer has ended. `failed` has its exception.
    pub fn leave(&self, class: &'static Class, failed: Option<String>) {
        if let Some(why) = failed.filter(|_| !self.aside.is_on_the_way(class)) {
            self.refuse_running(&why);
        }
        self.running.lock().unwrap_or_else(|e| e.into_inner()).pop();
    }

    /// Notes a native without a mark that code calls now. False if nobody may call it.
    pub fn allows(&self, native: &'static Method) -> bool {
        self.aside.note_native(native)
    }
}

impl Env {
    /// For [`Needs`](crate::Needs) of natives whose answers differ between sessions: None while a class starts that
    /// starts again in each session.
    pub(crate) fn needs_other_start(&self, what: &str) -> Option<String> {
        let again = self.vm().maker.as_ref().is_some_and(Maker::starts_again);
        (!again).then(|| what.to_owned())
    }

    /// While a start image is made, this stops the static initializers that run now, because one asks for something that
    /// differs between sessions. In a session it does nothing.
    pub(crate) fn needs_session(&self, what: &str) -> Result<(), Thrown> {
        match &self.vm().maker {
            Some(maker) if !maker.aside.is_on() => Err(self.refuse(maker, &format!("needs {what}"))),
            _ => Ok(()),
        }
    }

    /// Stops the static initializers that run now, because an image must not have what they would do next.
    pub(crate) fn refuse(&self, maker: &Maker, why: &str) -> Thrown {
        maker.refuse_running(why);
        self.throw("java/lang/InternalError", why)
    }
}

/// What an image has.
#[derive(Clone, Debug, Default)]
pub struct Made {
    pub classes: usize,
    /// Classes whose static initializers have run.
    pub started: usize,
    /// The other classes that the list wanted to start, and why they did not.
    pub refused: Vec<(String, String)>,
    /// Bytes of class data, of tables, and of the heap.
    pub class_bytes: usize,
    pub table_bytes: usize,
    pub heap_bytes: usize,
    /// Calls of natives that each session does again.
    pub calls: usize,
    pub file: PathBuf,
}

#[derive(Debug)]
pub enum MakeError {
    Start(StartError),
    /// The file could not be written.
    Write(Refused),
    /// A native method with the mark for start images does something that an image cannot have.
    Native(String),
    /// The classes of an app cannot be linked ahead of time.
    App(String),
}

impl std::fmt::Display for MakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MakeError::Start(e) => write!(f, "{e}"),
            MakeError::Write(e) => write!(f, "cannot write the start image: {e}"),
            MakeError::Native(text) => write!(f, "cannot make the start image: {text}"),
            MakeError::App(text) => write!(f, "cannot link the classes of the app ahead of time: {text}"),
        }
    }
}

impl std::error::Error for MakeError {}

impl From<StartError> for MakeError {
    fn from(e: StartError) -> Self {
        MakeError::Start(e)
    }
}

/// Makes machine code for an image and maps nothing: it gets the runtime with all classes of the image, the path of the file
/// and the key for it. None if there is no compiler for this processor.
pub type MakeCode<'a> = &'a dyn Fn(&Env, &Path, &Key) -> Result<Option<Digest32>, String>;

/// Makes the start image for sessions with this platform and these natives, and puts it where
/// [`start_images`](Options::start_images) of the options leads. `list` has the classes in the order in which a session needs them, one on
/// each line with slashes: `java/lang/String`. A line that begins with `-` names a class that is only linked.
///
/// `steps` run after them.
///
/// None if the image is there already, or if another process makes it now.
pub fn make(
    options: &Options,
    natives: impl Fn() -> Registry,
    list: &str,
    steps: &[Step],
    code: Option<MakeCode<'_>>,
) -> Result<Option<Made>, MakeError> {
    let Some(StartImages { folder, target }) = &options.start_images else { return Ok(None) };
    let failed = |e: std::io::Error| MakeError::Write(e.into());
    std::fs::create_dir_all(folder).map_err(failed)?;
    // The lock ends with the process, also when that ends too early.
    let lock = std::fs::File::create(folder.join("lock")).map_err(failed)?;
    if let Err(std::fs::TryLockError::WouldBlock) = lock.try_lock() {
        return Ok(None);
    }
    let key = key::of(options, &natives().into(), target).map_err(failed)?;
    let there = format::open(&key::image_in(folder, &key), &key);
    // A session refuses an image without its code, so a damaged file of either kind makes both again.
    let has_code = |i: &format::ImageFile| {
        i.head.code.as_ref().is_none_or(|code| {
            let name = Digest32 { digest: code.digest, length: code.length };
            ahead::is_whole(Part::Platform, &key::code_in(folder, &key), &key, name)
        })
    };
    if there.is_ok_and(|mut i| i.check_contents().is_ok() && has_code(&i)) {
        return Ok(None);
    }
    let mut maker = Maker::default();
    loop {
        let first = maker.aside.first.clone();
        let before = maker.refused.get_mut().unwrap_or_else(|e| e.into_inner()).len();
        let memory = Memory::new(options)?;
        let tables = memory.tables;
        let env = Vm::begin(options.clone(), Arc::new(natives().into()), memory, Some(maker))?;
        let result = run(&env, list, steps);
        let this = env.vm().maker.as_ref().expect("it was given above");
        let mut refused = this.refused.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(thrown) = result {
            // Without these classes there is no image.
            let text = env.describe(env.catch(thrown));
            let why: Vec<String> = refused.iter().map(|(c, why)| format!("{}: {why}", shown(c))).collect();
            return Err(MakeError::Native(format!("{text}\n{}", why.join("\n"))));
        }
        let next = this.aside.first_of_next();
        if refused.len() == before && next == first {
            let left = this.aside.leftovers(&env).into_iter();
            refused.extend(left.map(|(class, why)| (class.desc().to_vec(), why)));
        }
        if refused.len() == before && next == first {
            let made = write(&env, tables, folder, &key, code, &refused)?;
            remove_old(folder, "image");
            remove_parts(folder);
            return Ok(Some(made));
        }
        let aside = Aside::with_first(next);
        maker = Maker { refused: Mutex::new(refused), aside, ..Maker::default() };
    }
}

/// What a refused thing is for people: a class by its descriptor, or a step by its name.
fn shown(name: &[u8]) -> String {
    if name.ends_with(b";") { dotted(name) } else { format!("the step `{}`", mutf8_str(name)) }
}

/// Runs the static initializers of a list without an image, and gives the natives without a mark that they call, with the
/// classes that do so. It shows what to mark, or to leave, for another platform or another list. The second part has the
/// classes that did not start, and why.
#[allow(clippy::type_complexity)]
pub fn survey(
    options: &Options,
    natives: Registry,
    list: &str,
    steps: &[Step],
) -> Result<(BTreeMap<String, BTreeSet<String>>, Vec<(String, String)>), MakeError> {
    let maker = Maker { survey: Some(Mutex::default()), ..Maker::default() };
    let env = Vm::begin(options.clone(), Arc::new(natives.into()), Memory::new(options)?, Some(maker))?;
    let result = run(&env, list, steps);
    if let Err(thrown) = result {
        return Err(MakeError::Native(env.describe(env.catch(thrown))));
    }
    let maker = env.vm().maker.as_ref().expect("it was given above");
    let calls = maker.survey.iter().map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).clone());
    let refused = maker.refused.lock().unwrap_or_else(|e| e.into_inner());
    Ok((calls.flatten().collect(), refused.iter().map(|(name, why)| (shown(name), why.clone())).collect()))
}

impl Vm {
    /// The classes of the boot class path that this session has used so far, in the form that [`make`] takes.
    pub fn used_classes(&self) -> String {
        let mut list = String::new();
        for class in self.classes().iter().filter(|c| c.loader().is_boot() && c.dex().is_some()) {
            // The descriptor without `L` and `;`.
            let name = mutf8_str(&class.desc()[1..class.desc().len() - 1]);
            list.push_str(if class.is_initialized() { "" } else { "-" });
            list.push_str(&name);
            list.push('\n');
        }
        list
    }
}

impl Vm {
    /// The methods of the boot class path that this session has called so far, also those that the maker of its start image has
    /// called. Each line has the name of a DEX file and the offset of the code in it, for a platform without the other code.
    pub fn used_methods(&self) -> String {
        let mut used = BTreeSet::new();
        for class in self.classes().iter() {
            let has_run = |m: &&'static Method| m.code_off != 0 && m.kind() != crate::class::Kind::Slow as u8;
            for m in class.methods_and_copies().filter(has_run).filter(|m| m.class().loader().is_boot()) {
                used.extend(m.class().file().map(|file| (file.name.as_str(), m.code_off)));
            }
        }
        used.iter().map(|(file, off)| format!("{file} {off}\n")).collect()
    }
}

fn run(env: &Env, list: &str, steps: &[Step]) -> Result<(), Thrown> {
    let vm = env.vm();
    vm.peers.set_apart(true);
    // Code that asks for the current thread gets one that has no name and no place in the image. The group is that of the main
    // thread in each session, and channels need the lock.
    let known = vm.known();
    let thread = env.alloc_words(known.thread.object_size).ok_or_else(|| env.throw_no_memory(0))?;
    let thread = Ref::from_offset(thread);
    env.store_at(thread, CLASS_WORD, known.thread.id as i32, Relaxed);
    env.peer.set(thread);
    vm.maker.iter().for_each(|maker| maker.thread.store(thread.offset(), Relaxed));
    let object = env.alloc_object(env.find_class_static("java/lang/Object")?)?;
    env.set_field(thread, "blockerLock", object)?;
    let group: Ref = env.static_field("java/lang/ThreadGroup", "mainThreadGroup")?;
    env.store_at(thread, known.thread_group_of, group, Relaxed);
    env.note_refs(thread);
    let guarded = guard_properties(env)?;
    for name in vm.maker.iter().flat_map(|m| &m.aside.first) {
        // Most of them need a session. The maker notes why.
        if let Some(class) = env.load(vm.boot_loader(), name)?
            && let Err(t) = env.initialize(class)
        {
            env.catch(t);
        }
    }
    for line in list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (name, start) = line.strip_prefix('-').map_or((line, true), |name| (name, false));
        // A platform can lack classes that another one has.
        let class = match env.load(vm.boot_loader(), &descriptor_of(name)) {
            Ok(Some(class)) => class,
            Ok(None) => continue,
            Err(t) => {
                env.catch(t);
                continue;
            }
        };
        if start && let Err(t) = env.initialize(class) {
            // The maker has noted why.
            env.catch(t);
        }
    }
    vm.maker.iter().for_each(|maker| env.run_steps_ahead(maker, steps));
    for m in guarded {
        m.native.store(0, Relaxed);
        m.kind.store(crate::class::Kind::Slow as u8, Release);
    }
    Ok(())
}

/// Lets go of everything that belongs to this runtime, and frees what is dead then.
fn let_go(env: &Env) -> Result<(), MakeError> {
    let failed = |thrown| MakeError::Native(env.describe(env.catch(thrown)));
    let vm = env.vm();
    // Answers for method handles.
    vm.dynamic.lock().unwrap_or_else(|e| e.into_inner()).clear();
    run_finalizers(env).map_err(failed)?;
    env.peer.set(Ref::NULL);
    vm.maker.iter().for_each(|maker| maker.journal.forget_dead(&vm.peers));
    // References that this clears wait in the image for the thread of a session.
    collect_exactly(env);
    put_in_order(env).map_err(failed)
}

/// Does what the threads for finalizers and cleaners do in a session. Objects that wait for them would stay in the image.
fn run_finalizers(env: &Env) -> Result<(), Thrown> {
    /// What a finalizer lets go can have one too.
    const ROUNDS: usize = 8;
    let vm = env.vm();
    for _ in 0..ROUNDS {
        collect_exactly(env);
        put_in_order(env)?;
        let pending = Ref::from_offset(vm.pending.swap(0, Relaxed));
        if pending.is_null() {
            return Ok(());
        }
        let enqueue = "(Ljava/lang/ref/Reference;Ljava/util/concurrent/atomic/AtomicInteger;)V";
        let count = env.new_object("java/util/concurrent/atomic/AtomicInteger", "()V", ())?;
        env.call_static::<()>("java/lang/ref/ReferenceQueue", "enqueuePending", enqueue, (pending, count))?;
        while finalize_next(env)? {}
    }
    Ok(())
}

/// Puts the references that a collection has cleared in the order of their addresses. The threads of the collector find them in
/// another order each time, and they stay in the image, in this list or in a queue.
fn put_in_order(env: &Env) -> Result<(), Thrown> {
    const NEXT: &str = "pendingNext";
    let list = &env.vm().pending;
    let first = Ref::from_offset(list.load(Relaxed));
    let (mut all, mut last) = (Vec::new(), first);
    while !last.is_null() {
        all.push(last.offset());
        last = env.field(last, NEXT)?;
        // The list is a ring.
        if last == first {
            break;
        }
    }
    all.sort_unstable();
    for (n, own) in all.iter().enumerate() {
        env.set_field(Ref::from_offset(*own), NEXT, Ref::from_offset(all[(n + 1) % all.len()]))?;
    }
    list.store(all.first().copied().unwrap_or(0), Relaxed);
    Ok(())
}

/// Collects garbage without a look at the stack. An old place there could keep an object, and each maker has others.
pub(super) fn collect_exactly(env: &Env) {
    let vm = env.vm();
    let ignores = |on| vm.maker.iter().for_each(|m| m.ignores_stack.store(on, Relaxed));
    ignores(true);
    vm.collect(env, Extent::WithSoft, None);
    ignores(false);
}

/// Runs one finalizer. False if none waits.
fn finalize_next(env: &Env) -> Result<bool, Thrown> {
    let finalizer = "java/lang/ref/FinalizerReference";
    let queue: Ref = env.static_field(finalizer, "queue")?;
    let reference: Ref = env.call(queue, "poll", "()Ljava/lang/ref/Reference;", ())?;
    if reference.is_null() {
        return Ok(false);
    }
    let remove = "(Ljava/lang/ref/FinalizerReference;)V";
    env.call_static::<()>(finalizer, "remove", remove, (reference,))?;
    let object: Ref = env.call(reference, "get", "()Ljava/lang/Object;", ())?;
    env.call::<()>(reference, "clear", "()V", ())?;
    // As in a session, nobody hears of an exception here.
    if let Err(thrown) = env.call::<()>(object, "finalize", "()V", ()) {
        env.catch(thrown);
    }
    Ok(true)
}

/// True for a system property that differs between sessions.
///
/// Those for the language are not among them. Each session starts with the same ones, and an app gets the language of the
/// user with its configuration, as on a phone whose language changes. A session that sets such a property has no image.
pub(crate) fn is_of_session(property: &str) -> bool {
    const NAMES: &[&str] = &["java.io.tmpdir", "java.class.path", "os.arch"];
    const STARTS: &[&str] = &["user.timezone", "http"];
    NAMES.contains(&property) || STARTS.iter().any(|start| property.starts_with(start))
}

/// Puts checks in front of the methods that read system properties. The result has the methods, which get their own code
/// back at the end.
fn guard_properties(env: &Env) -> Result<Vec<&'static Method>, Thrown> {
    const TEXT: &str = "Ljava/lang/String;";
    let system = env.find_class_static("java/lang/System")?;
    env.initialize(system)?;
    let read = |env: &Env, args: &[u32]| -> Result<u64, Thrown> {
        let name = Ref::from_offset(args[0]);
        let text = env.string(name)?;
        if is_of_session(&text) {
            env.needs_session(&format!("the property {text}"))?;
        }
        let all: Ref = env.static_field("java/lang/System", "props")?;
        let value: Ref = env.call(all, "getProperty", &format!("({TEXT}){TEXT}"), (name,))?;
        // The second argument is what the caller wants when there is no value.
        let default = args.get(1).copied().unwrap_or(0);
        Ok(if value.is_null() { default } else { value.offset() }.into())
    };
    // These two take only names out of it that are the same in all sessions.
    const READERS: [&[u8]; 2] = [b"Ljava/io/File;", b"Ljdk/internal/util/StaticProperty;"];
    let all = |env: &Env, m: &Method| -> Result<u64, Thrown> {
        let maker = env.vm().maker.as_ref();
        if !maker.is_some_and(|m| m.youngest().is_some_and(|c| READERS.contains(&c.desc()))) {
            env.needs_session(&m.full_name())?;
        }
        let all: Ref = env.static_field("java/lang/System", "props")?;
        Ok(all.offset().into())
    };
    let methods = [
        ("getProperty", format!("({TEXT}){TEXT}"), NativeCode::raw(move |env, _, args| read(env, args))),
        (
            "getProperty",
            format!("({TEXT}{TEXT}){TEXT}"),
            NativeCode::raw(move |env, _, args| read(env, args)),
        ),
        ("getProperties", "()Ljava/util/Properties;".into(), NativeCode::raw(move |env, m, _| all(env, m))),
    ];
    let mut guarded = Vec::new();
    for (name, descriptor, code) in methods {
        let Some(m) = system.find_own_method(name, &descriptor) else { continue };
        let Some(at) = env.vm().space().add_native(env.vm().keep(code)) else { continue };
        // The collector takes a method with code units for bytecode.
        m.insns.store(0, Relaxed);
        m.native.store(at, Relaxed);
        m.kind.store(crate::class::Kind::Native as u8, Release);
        guarded.push(m);
    }
    Ok(guarded)
}

fn write(
    env: &Env,
    tables: (u32, u32),
    folder: &Path,
    key: &Key,
    code: Option<MakeCode<'_>>,
    refused: &BTreeMap<Vec<u8>, String>,
) -> Result<Made, MakeError> {
    let vm = env.vm();
    let space = vm.space();
    let memory = |e| MakeError::Start(StartError::Memory(e));
    env.settle_classes();
    let code = code.map(|make| add_code(env, &key::code_in(folder, key), key, make)).transpose()?.flatten();
    env.settle_objects();
    let maker = vm.maker.as_ref().expect("this runtime makes an image");
    let (journal, proxies) = (&maker.journal, maker.proxies());
    let_go(env)?;
    // The code from a part has another place in each session, so there the first call looks for it again.
    for class in vm.classes().iter() {
        let has_run = |m: &&'static Method| m.kind() == crate::class::Kind::Bytecode as u8;
        for m in class.methods_and_copies().filter(has_run) {
            if m.class().file().is_some_and(|file| file.lacks(m.code_off)) {
                m.kind.store(crate::class::Kind::Slow as u8, Release);
            }
        }
    }
    vm.heap().clear_free(|o| object_size(vm, o));
    check(env)?;

    let names_start = space.files_end();
    let steps = maker.steps_done.lock().unwrap_or_else(|e| e.into_inner());
    let steps = space.keep_all(steps.iter().map(|name| hash_of(name.as_bytes())).collect());
    let boot = vm.boot_loader().path.get().expect("the boot loader has its files since the start");
    boot.build_index(space).map_err(memory)?;
    let index = boot.index.get().copied().unwrap_or(&[]);
    let classes = vm.classes().clone();
    let rows: Vec<(u32, u32)> = classes.iter().map(|c| (hash_of(c.desc()), c.id)).collect();
    let by_name = table::make(space, rows.into_iter()).map_err(memory)?;
    let strings = table::make(space, vm.interned.rows().into_iter()).map_err(memory)?;
    let names_end = space.files_end();
    let (heap_end, large) = vm.heap().parts();
    let page = sys::PAGE as u32;
    let starts = ((heap_end - HEAP_START) / 64).next_multiple_of(page);
    let large_start = large.first().map_or(APP_OBJECTS, |l| l[0] & !(page - 1));

    let place = space.add_zeros(size_of::<Roots>()).map_err(memory)?.cast::<Roots>();
    let roots = Roots {
        static_base: vm.static_base(),
        class_class: At::of(vm.class_class()),
        primitives: vm.primitives().map(|c| At::of(Some(c))),
        classes: Many::of(space.keep_all(classes.iter().map(|c| At::of(Some(*c))).collect())),
        by_name: Many::of(by_name),
        index: Many::of(index),
        strings: Many::of(strings),
        large: Many::of(space.keep_all(large)),
        heap_end,
        pending: vm.pending.load(Relaxed),
        starts,
        files_end: space.files_end(),
        calls: Many::of(journal.keep(vm)),
        proxies: Many::of(space.keep_all(proxies)),
        steps: Many::of(steps),
        natives: space.natives(),
    };
    // SAFETY: the memory is new, large enough and aligned to a page.
    unsafe { place.write(roots) };
    classes.iter().for_each(|c| c.detach());
    let at = space.offset_of(place);
    let parts = [
        (Kind::Roots, at, at + size_of::<Roots>() as u32),
        (Kind::Classes, META_START, space.meta_end()),
        (Kind::Resolved, tables.0, tables.1),
        (Kind::Heap, HEAP_START, heap_end),
        (Kind::Large, large_start, APP_OBJECTS),
        (Kind::Starts, STARTS_START, STARTS_START + starts),
        (Kind::Names, names_start, names_end),
    ];
    let parts: Vec<format::Part<'_>> =
        parts.iter().filter(|p| p.1 < p.2).map(|p| (p.0, p.1, space.bytes(p.1, p.2))).collect();
    let file = key::image_in(folder, key);
    let code = code.map(|c| format::Code { digest: c.digest, length: c.length });
    format::write(&file, key, code, &parts).map_err(MakeError::Write)?;
    Ok(Made {
        classes: classes.len(),
        started: classes.iter().filter(|c| c.is_initialized()).count(),
        refused: refused.iter().map(|(name, why)| (shown(name), why.clone())).collect(),
        class_bytes: (space.meta_end() - META_START) as usize,
        table_bytes: (tables.1 - tables.0 + names_end - names_start) as usize,
        heap_bytes: (heap_end - HEAP_START + APP_OBJECTS - large_start) as usize,
        calls: journal.count(),
        file,
    })
}

/// Makes the file with machine code and gives the methods their entries into it. In the image they have them already.
fn add_code(env: &Env, path: &Path, key: &Key, make: MakeCode<'_>) -> Result<Option<Digest32>, MakeError> {
    let failed = |text: String| MakeError::Native(format!("no machine code: {text}"));
    let Some(name) = make(env, path, key).map_err(failed)? else { return Ok(None) };
    // The compiler has linked more classes.
    env.settle_classes();
    env.vm().map_ahead(Part::Platform, path, key, Some(name)).map_err(|e| failed(e.to_string()))?;
    env.vm().enter_ahead(Part::Platform);
    Ok(Some(name))
}

/// Removes images of other programs and platforms that no session [holds](crate::mem::space::Space::hold). A few new ones
/// stay, because somebody can use two versions of the program in turns.
pub(super) fn remove_old(folder: &Path, extension: &str) {
    const KEPT: usize = 3;
    let files: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect();
    let mut images: Vec<_> = files
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    images.sort();
    let old = images.len().saturating_sub(KEPT);
    for (_, path) in &images[..old] {
        // The lock ends with this round.
        let file = std::fs::File::open(path);
        if !file.as_ref().is_ok_and(|f| f.try_lock().is_ok()) {
            continue;
        }
        let name = path.file_stem().unwrap_or_default().as_encoded_bytes();
        let is_part = |p: &&std::path::PathBuf| {
            p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(name)) && !name.is_empty()
        };
        // Its machine code and its plan go with it. Windows keeps a file that a session has mapped, and the next maker tries it
        // again.
        files.iter().filter(is_part).for_each(|p| _ = std::fs::remove_file(p));
    }
}

/// Removes what makers have left that did not come to their end. The caller has the lock of the folder, so no other one works.
fn remove_parts(folder: &Path) {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let is_left = |p: &std::path::PathBuf| match p.extension().and_then(|e| e.to_str()) {
        Some("new") => true,
        // The image comes last, and nobody opens these without it.
        Some("code" | "pages") => !p.with_extension("image").exists(),
        _ => false,
    };
    // An error here costs only the space.
    files.filter(is_left).for_each(|p| _ = std::fs::remove_file(p));
}

/// The field of an object that names something of this process: one of `numbers`, or a file.
fn host_number(env: &Env, object: u32, numbers: &HashSet<i64>) -> Option<String> {
    let vm = env.vm();
    let class = vm.class_at(object);
    // The static fields of a class lie in its object.
    let (mut up, is_static) = if class.flags & flag::CLASS != 0 {
        (Some(vm.class_of_mirror(object)), true)
    } else {
        (Some(class), false)
    };
    while let Some(c) = up {
        let (statics, others) = c.fields().split_at(c.static_count as usize);
        for f in if is_static { statics } else { others } {
            let found = match f.letter() {
                b'J' => {
                    let (low, high) = (vm.word(object + f.offset()), vm.word(object + f.offset() + 4));
                    numbers.contains(&((u64::from(high) << 32 | u64::from(low)) as i64))
                }
                // The first three are the standard streams.
                b'I' if c.desc() == b"Ljava/io/FileDescriptor;" => {
                    !is_static && f.name() == "descriptor" && vm.word(object + f.offset()) as i32 > 2
                }
                _ => false,
            };
            if found {
                return Some(format!("{f:?}"));
            }
        }
        up = if is_static { None } else { c.parent() };
    }
    None
}

/// Looks for what other sessions could not use.
fn check(env: &Env) -> Result<(), MakeError> {
    let vm = env.vm();
    let mut kept = BTreeSet::new();
    vm.globals.update(|r| {
        // Long literals have one too, and in the image they stay without it. A session makes those of proxies again.
        let class = vm.class_at(r.offset());
        let of_proxy = class.is_array() || class.id == vm.known().method.id;
        if !class.is_string() && !of_proxy {
            kept.insert(class.name());
        }
        r
    });
    if !kept.is_empty() {
        let names = kept.into_iter().collect::<Vec<_>>().join(", ");
        return Err(MakeError::Native(format!("natives keep references to Java objects: {names}")));
    }
    let own_thread = vm.maker.as_ref().map_or(0, |maker| maker.thread.load(Relaxed));
    let (mut locked, mut threads, mut buffers, mut stale) = (None, 0, 0, None);
    let known = vm.maker.as_ref().map(|m| m.journal.results()).unwrap_or_default();
    let numbers: HashSet<i64> =
        vm.peers.alive().into_iter().filter(|raw| !known.contains(&(*raw as u64))).collect();
    vm.heap().each_object(|o| {
        if vm.word(o + LOCK_WORD) != 0 {
            locked = Some(vm.class_at(o).name());
        }
        // A thread that nobody has started is an object as all others.
        let runs = |o| vm.word(o + vm.known().thread_peer) != 0 || o == own_thread;
        threads += usize::from(vm.class_at(o).is_subclass_of(vm.known().thread) && runs(o));
        buffers += usize::from(is_direct_buffer(vm, o));
        if stale.is_none() {
            stale = host_number(env, o, &numbers).map(|field| (field, o));
        }
    });
    if let Some(o) = vm.heap().object_in_two_blocks(|o| object_size(vm, o)) {
        return Err(MakeError::Native(format!("a {} lies in two blocks of the heap", vm.class_at(o).name())));
    }
    if let Some((field, object)) = stale {
        let holders = holders(env, object);
        let text = format!("{field} has the number of a host object or of an open file, and {holders}");
        return Err(MakeError::Native(text));
    }
    if let Some(name) = locked {
        return Err(MakeError::Native(format!("a static initializer has left a {name} locked")));
    }
    if buffers > 0 {
        let text = format!("static initializers keep {buffers} buffers outside of the Java heap");
        return Err(MakeError::Native(text));
    }
    if threads > 0 {
        return Err(MakeError::Native(format!("static initializers keep {threads} threads")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_without_an_image_go() {
        let folder = std::env::temp_dir().join(format!("bareapk-parts-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let stays = ["a.code", "a.image", "a.pages", "b.image", "lock"];
        for name in stays.iter().chain(&["c.code", "d.pages", "e.image.7-0.new"]) {
            std::fs::write(folder.join(name), "").unwrap();
        }
        remove_parts(&folder);
        let files =
            std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut left: Vec<_> = files.collect();
        left.sort();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(left, stays);
    }
}
