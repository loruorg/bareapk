//! Makes code before anybody runs it: a file that all sessions map, see [`bareapk_vm::compiled::ahead`].

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_vm::compiled::ahead::{self, Digest32, Part, Piece};
use bareapk_vm::{Class, Env, Method, Vm};
use cranelift_codegen::Context;

use crate::Refused;
use crate::compile::{Cells, Quality, Shared, Translated, lock};
use crate::plan::Extent;
use crate::profile::{self, Feedback, FindClass};

/// Cranelift walks through large methods by recursion.
const STACK: usize = 16 << 20;

/// What was made.
#[derive(Debug)]
pub struct Made {
    pub name: Digest32,
    /// Methods with code.
    pub methods: usize,
    /// Those that the compiler refused, and why.
    pub refused: Vec<(&'static Method, Refused)>,
    /// Bytes of machine code.
    pub code: usize,
    pub time: Duration,
}

/// What code depends on besides the runtime and the platform: the processor and the settings of the compiler.
pub fn target() -> Result<String, Refused> {
    let isa = crate::compile::isa(Quality::Best)?;
    let flags = isa.isa_flags().into_iter().map(|f| f.to_string());
    Ok(format!("{} {} {}", isa.triple(), isa.flags(), flags.collect::<Vec<_>>().join(" ")))
}

/// Looks up everything that methods name, so that their code finds it at its place. That links classes and makes strings, so
/// it comes before the maker of a start image writes down where things are. No static initializer runs.
pub fn prepare(env: &Env, methods: &[&'static Method]) {
    prepare_for(env, methods, Extent::Usual);
}

fn prepare_for(env: &Env, methods: &[&'static Method], extent: Extent) {
    let mut seen: HashSet<u32> = methods.iter().map(|m| m.number()).collect();
    let mut now = methods.to_vec();
    // Methods that become a part of others count too, and those inside of them.
    for _ in 0..crate::plan::DEEPEST {
        let small = |m: &&'static Method| m.code_units() <= extent.units();
        let found: Vec<_> = now.iter().flat_map(|m| env.resolve_all(m)).filter(small).collect();
        now = found.into_iter().filter(|m| seen.insert(m.number())).collect();
    }
    now.iter().for_each(|m| _ = env.resolve_all(m));
}

/// Makes the code of methods and writes the file. The methods do not use it before the file is mapped.
pub fn make(
    env: &Env,
    part: Part,
    methods: &[&'static Method],
    path: &Path,
    key: &[u8; 32],
) -> Result<Made, Refused> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    make_with(env, part, methods, HashMap::new(), threads, path, key)
}

/// Makes the file of an app, for [`Part::App`], out of the [notes](crate::Keeper::notes) of a session. `find` gives the classes
/// of the app, which are where all sessions will have them. Methods of other classes stay out. One thread does the work, because the user can do
/// something else meanwhile.
pub fn make_kept(
    env: &Env,
    find: FindClass<'_>,
    notes: &str,
    path: &Path,
    key: &[u8; 32],
) -> Result<Made, Refused> {
    let mut listed = profile::read(env, find, notes);
    listed.methods.retain(|m| m.has_fixed_place());
    // If the file gets full, it has the code that runs often.
    listed.methods.sort_by_key(|m| !listed.seen.contains_key(&m.number()));
    prepare_for(env, &listed.methods, Extent::Much);
    make_with(env, Part::App, &listed.methods, listed.seen, 1, path, key)
}

/// The units have their places before there is code, so a method without code keeps its own.
fn empty(method: &'static Method) -> Piece {
    Piece {
        method,
        bytes: Vec::new(),
        inlined: Vec::new(),
        calls: Vec::new(),
        links: Vec::new(),
        probes: Vec::new(),
        counter: 0,
        has_loop: false,
        seen: None,
        names: Vec::new(),
    }
}

/// The same as [`make`] with what earlier code of the methods has seen.
fn make_with(
    env: &Env,
    part: Part,
    methods: &[&'static Method],
    seen: HashMap<u32, Arc<Feedback>>,
    threads: usize,
    path: &Path,
    key: &[u8; 32],
) -> Result<Made, Refused> {
    let start = Instant::now();
    let failed = |e: &dyn std::fmt::Display| Refused::Failed(e.to_string());
    let cells = Cells::Ahead(part, AtomicU32::new(0), methods.iter().map(|m| m.number()).collect());
    // An app runs most of its methods only while it starts. Quick code is enough for all about which nobody knows more.
    let is_quick = part == Part::App;
    let shared = Shared::new(env.vm(), cells, crate::Options::default().rounds, is_quick)?.with_seen(seen);
    let seen = shared.all_seen();
    // In an order that is the same in each run.
    let noted = |m: &Method| {
        let calls = seen.get(&m.number())?.iter();
        let numbers = |c: &[&'static Class]| c.iter().map(|c| c.number()).collect::<Vec<_>>();
        let mut all: Vec<_> = calls.map(|(path, classes)| (path.clone(), numbers(classes))).collect();
        all.sort_unstable();
        Some(all)
    };
    let (next, size) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let done: Mutex<Vec<(usize, Piece, Option<Refused>)>> = Mutex::default();
    let vm: &Arc<Vm> = env.vm();
    let work = || {
        while let Some((n, method)) =
            Some(next.fetch_add(1, Relaxed)).and_then(|n| Some((n, *methods.get(n)?)))
        {
            let mut context = Context::new();
            if size.load(Relaxed) > part.most_code() {
                let full = Refused::Failed("the file is full".into());
                lock(&done).push((n, empty(method), Some(full)));
                continue;
            }
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shared.translate(vm, method, None, part.unit_number(n), &mut context)
            }));
            let (piece, refused) = match made {
                Ok(Ok(m)) => {
                    let Translated { bytes, inlined, calls, links, probes, counter, has_loop, names } = m;
                    let seen = noted(method);
                    size.fetch_add(bytes.len(), Relaxed);
                    let piece = Piece {
                        method,
                        bytes,
                        inlined,
                        calls,
                        links,
                        probes,
                        counter,
                        has_loop,
                        seen,
                        names,
                    };
                    (piece, None)
                }
                Ok(Err(e)) => (empty(method), Some(e)),
                Err(_) => (empty(method), Some(Refused::Failed("the compiler panicked".into()))),
            };
            lock(&done).push((n, piece, refused));
        }
    };
    let threads = threads.clamp(1, methods.len().max(1));
    env.blocking(|| {
        std::thread::scope(|s| {
            for _ in 0..threads {
                let thread = std::thread::Builder::new().name("compiler".into()).stack_size(STACK);
                // With fewer threads it takes longer, and without any the list stays empty.
                if thread.spawn_scoped(s, work).is_err() {
                    break;
                }
            }
        });
    });
    let mut done = std::mem::take(&mut *lock(&done));
    if done.len() != methods.len() {
        return Err(Refused::Failed("no thread for the compiler".into()));
    }
    done.sort_by_key(|d| d.0);
    let (mut pieces, mut refused) = (Vec::with_capacity(done.len()), Vec::new());
    for (_, piece, why) in done {
        refused.extend(why.map(|w| (piece.method, w)));
        pieces.push(piece);
    }
    let code = pieces.iter().map(|p: &Piece| p.bytes.len()).sum();
    let name = ahead::write(part, path, key, &pieces, shared.cells_used()).map_err(|e| failed(&e))?;
    Ok(Made { name, methods: methods.len() - refused.len(), refused, code, time: start.elapsed() })
}
