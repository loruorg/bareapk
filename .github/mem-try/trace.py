"""Writes reports about the heap into a copy of the source, for a measurement: each collection, each stop of all threads, and each wait for memory over 5 ms, into a file in the temporary folder.

usage: trace.py FOLDER_OF_THE_SOURCE
"""
import sys
r=sys.argv[1]+'/crates/bareapk-vm/src/mem/heap/sweep.rs'
s=open(r).read()
a="""        let marks = &self.found().marks;
        let mut b = self.lock();
        let b = &mut *b;
"""
assert s.count(a)==1
s=s.replace(a,a+"""        crate::mem::trace(&format!("close full {full} live {} since {} taken {} large part {} trigger {} step {} left: clean {} free {} holes {}", self.live.load(Relaxed) >> 20, self.since.load(Relaxed) >> 20, (b.low - self.ahead_end) >> 20, (super::APP_OBJECTS - b.high) >> 20, self.trigger.load(Relaxed) >> 20, self.step.load(Relaxed) >> 20, b.clean.len(), b.free.len(), b.holes.len()));
""")
a="""        b.holes.sort_by(|a, b| b.cmp(a));
"""
assert s.count(a)==1
s=s.replace(a,a+"""        crate::mem::trace(&format!("  swept live {} taken {} since {} free {} holes {} clean {} large {}", live >> 20, (b.low - self.ahead_end) >> 20, self.since.load(Relaxed) >> 20, b.free.len(), b.holes.len(), b.clean.len(), rubbish.live >> 20));
""")
assert s.count('trace(')==2
open(r,'w').write(s)

r=sys.argv[1]+'/crates/bareapk-vm/src/mem/collect.rs'
s=open(r).read()
a="""        let stopped = self.stop_world(Some(env), world);
        env.set_saved_sp(sp);
"""
assert s.count(a)==1
s=s.replace(a,a.replace("        env.set","        let waited = start.elapsed().as_micros();\n        env.set"))
# The stop ends where the others are let go. What this thread needs until it goes on itself is no stop of the app.
a="""        let result = work(&stopped.others);
"""
assert s.count(a)==1
s=s.replace(a,a+"""        let (stood, worked) = (start.elapsed().as_micros(), (self.thread_time() - busy).max(0) / 1000);
""")
a="""        env.ask(crate::thread::POLL_CLEAR);
"""
i=s.index(a,s.index("let (stood, worked)"))
s=s[:i]+a+"""        crate::mem::trace(&format!("PAUSE {stood} us, waited {waited} us, worked {worked} us, went on after {} us", start.elapsed().as_micros() - stood));
"""+s[i+len(a):]
open(r,'w').write(s)

r=sys.argv[1]+'/crates/bareapk-vm/src/mem/mod.rs'
s=open(r).read()
s+="""
/// For a measurement: one line in a file of this process.
pub(crate) fn trace(text: &str) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<(std::time::Instant, std::fs::File)> = std::sync::OnceLock::new();
    let (start, mut file) = {
        let (start, file) = FILE.get_or_init(|| {
            let folder = std::env::temp_dir();
            let name = folder.join(format!("heap-trace-{}.txt", std::process::id()));
            (std::time::Instant::now(), std::fs::File::create(name).expect("a file for the trace"))
        });
        (start, file)
    };
    let _ = writeln!(file, "HEAP {:.2} {text}", start.elapsed().as_secs_f64() * 1e3);
}

/// For a measurement: time in us that this thread ran, and that it was ready and got no processor. Only for the threads with sound, because others come here all the time.
pub(crate) fn sched() -> Option<(u64, u64)> {
    thread_local!(static COUNTS: bool = matches!(std::thread::current().name(), Some("track" | "AAudio" | "OpenSL")));
    if !COUNTS.with(|c| *c) { return None; }
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let mut parts = text.split(' ').map(|n| n.trim().parse::<u64>().unwrap_or(0) / 1000);
    Some((parts.next()?, parts.next()?))
}

pub(crate) fn since(before: Option<(u64, u64)>) -> String {
    match (before, sched()) {
        (Some(a), Some(b)) => format!("ran {} us, aside {} us", b.0 - a.0, b.1 - a.1),
        _ => "ran ? us, aside ? us".into(),
    }
}
"""
open(r,'w').write(s)

# How long a thread waits for memory, besides the stops: each wait over 5 ms with its thread.
r=sys.argv[1]+'/crates/bareapk-vm/src/env.rs'
s=open(r).read()
a="""    fn alloc_after_collection(&self, size: u32) -> Option<u32> {
"""
assert s.count(a)==1
s=s.replace(a,"""    fn alloc_after_collection(&self, size: u32) -> Option<u32> {
        let (start, before, stopped, sched) = (std::time::Instant::now(), self.vm.gc_count(), self.vm.gc_stats().paused_us, crate::mem::sched());
        let why = WHY;
        let out = self.alloc_after_collection_(size);
        let took = start.elapsed().as_micros();
        if took > 5000 {
            crate::mem::trace(&format!("WAIT collection {took} us, thread {}, collections {}, {}, all stood still {} us, {why}", std::thread::current().name().unwrap_or("?"), self.vm.gc_count() - before, crate::mem::since(sched), self.vm.gc_stats().paused_us - stopped));
        }
        out
    }

    fn alloc_after_collection_(&self, size: u32) -> Option<u32> {
""")
goes_on = "may_go_on(&self.bump)" in s
s=s.replace("let why = WHY;", "let why = self.vm.heap().why(&self.bump);" if goes_on else 'let why = "collects";')
open(r,'w').write(s)
r=sys.argv[1]+'/crates/bareapk-vm/src/mem/heap.rs'
s=open(r).read()
a="""    fn alloc_slow(&self, bump: &Bump, size: u32, until: Until) -> Option<u32> {
"""
assert s.count(a)==1
s=s.replace(a,"""    fn alloc_slow(&self, bump: &Bump, size: u32, until: Until) -> Option<u32> {
        let (start, sched) = (std::time::Instant::now(), super::sched());
        let out = self.alloc_slow_(bump, size, until);
        let took = start.elapsed().as_micros();
        if took > 5000 {
            super::trace(&format!("WAIT block {took} us, thread {}, size {size}, {}", std::thread::current().name().unwrap_or("?"), super::since(sched)));
        }
        out
    }

    #[cold]
    fn alloc_slow_(&self, bump: &Bump, size: u32, until: Until) -> Option<u32> {
""")
if goes_on:
    a="    /// True for a thread that leaves a due collection to the others"
    assert s.count(a)==1
    s=s.replace(a,'''    pub fn why(&self, bump: &Bump) -> String {
        let way = if self.may_go_on(bump) { "goes on" } else { "collects" };
        format!("{way}: taken {} KB, native {} KB, trigger {} KB, used {} MB", bump.taken.get() >> 10, self.native.load(Relaxed) >> 10, self.trigger.load(Relaxed) >> 10, self.used() >> 20)
    }

'''+a)
open(r,'w').write(s)

# Where the time of a stop goes. Nothing is written to a file before the app goes on: the parts are kept in memory until then.
PARTS = ["stands", "roots", "code", "first objects", "own share", "helpers out", "cleared", "all marked", "weak", "interned", "monitors", "heap lock", "blocks", "large"]
r=sys.argv[1]+'/crates/bareapk-vm/src/mem/mod.rs'
s=open(r).read()
s+="""
static PARTS: [std::sync::atomic::AtomicU64; %d] = [const { std::sync::atomic::AtomicU64::new(0) }; %d];
/// For a measurement: a part of a stop has ended.
pub(crate) fn part(i: usize) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64 + 1;
    PARTS[i].store(now, std::sync::atomic::Ordering::Relaxed);
}
/// The parts of the last stop that took over 5 ms.
pub(crate) fn parts() -> String {
    const NAMES: [&str; %d] = %s;
    let mut before = 0;
    let mut out = String::new();
    for (place, name) in PARTS.iter().zip(NAMES) {
        let at = place.swap(0, std::sync::atomic::Ordering::Relaxed);
        if before != 0 && at > before + 5000 {
            out += &format!(" {name} {} ms,", (at - before) / 1000);
        }
        before = before.max(at);
    }
    if HELPED.swap(false, std::sync::atomic::Ordering::Relaxed) { out += " [with helpers]"; }
    out
}
static HELPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
thread_local!(static COLLECTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// For a measurement: the thread of the collector, and no helper, has come so far in the first marking of this stop.
pub(crate) fn part_of_marking(i: usize) {
    if i == 3 { COLLECTS.with(|c| c.set(PARTS[5].load(std::sync::atomic::Ordering::Relaxed) == 0)); }
    if COLLECTS.with(|c| c.get()) { part(i); HELPED.fetch_or(i == 4, std::sync::atomic::Ordering::Relaxed); }
}
""" % (len(PARTS), len(PARTS), len(PARTS), str(PARTS).replace("'", '"'))
open(r,'w').write(s)
def patch(name, pairs):
    f=sys.argv[1]+'/crates/bareapk-vm/src/mem/'+name
    s=open(f).read()
    for a, b in pairs:
        assert s.count(a)==1,(name, s.count(a), a)
        s=s.replace(a,b)
    open(f,'w').write(s)
def after(text, i): return (text, text + "        crate::mem::part(%d);\n" % i)
patch('collect.rs', [
    after("        env.set_saved_sp(sp);\n", 0),
    after("        self.mark_roots(&mut m, first_class, env, others);\n", 1),
    after("            self.free_code(&seen);\n        }\n", 2),
    ("        m.drain_parallel(workers);\n        m.clear_dead(&[flag::SOFT, flag::WEAK]);\n", "        m.drain_parallel(workers);\n        crate::mem::part(5);\n        m.clear_dead(&[flag::SOFT, flag::WEAK]);\n        crate::mem::part(6);\n"),
    after("        m.clear_dead(&[flag::SOFT, flag::WEAK, flag::PHANTOM, flag::FINALIZER]);\n        m.drain();\n", 7),
    after("        self.weaks.update(|r| if alive(r) { r } else { Ref::NULL });\n", 8),
    after("        self.interned.sweep(alive);\n", 9),
    after("        self.monitors.sweep(alive, |r| env.lock_word(r));\n", 10),
    ("went on after {} us\", start.elapsed().as_micros() - stood));\n", "went on after {} us, parts:{}\", start.elapsed().as_micros() - stood, crate::mem::parts()));\n"),
])
f=sys.argv[1]+'/crates/bareapk-vm/src/mem/heap/sweep.rs'
s=open(f).read()
line=next(l for l in s.splitlines(True) if 'trace(&format!("close full' in l)
s=s.replace(line, "        crate::mem::part(11);\n")
a="        let is_dead = |(at, _): &(&u32, &u32)| !marks.get(**at);\n"
assert s.count(a)==1
s=s.replace(a, "        crate::mem::part(12);\n"+a)
a="        let since = self.since.swap(0, Relaxed);\n"
assert s.count(a)==1
s=s.replace(a, "        crate::mem::part(13);\n"+a)
open(f,'w').write(s)

# The marking itself: until the first objects are done alone, until the collector had no work left the last time, and until all helpers are out.
import os
folder=sys.argv[1]+'/crates/bareapk-vm/src/mem/'
name='mark/helpers.rs' if os.path.exists(folder+'mark/helpers.rs') else 'mark.rs'
patch(name, [
    ("        let helpers = workers", "        crate::mem::part_of_marking(3);\n        let helpers = workers") if 'helpers' in name else
    ("        if workers < 2 {\n            return self.drain();\n", "        crate::mem::part_of_marking(3);\n        if workers < 2 {\n            return self.drain();\n"),
    ("            let Some(chunk) = door.rest(", "            crate::mem::part_of_marking(4);\n            let Some(chunk) = door.rest(") if 'helpers' in name else
    ("            pool.idle.fetch_add(1, SeqCst);\n", "            crate::mem::part_of_marking(4);\n            pool.idle.fetch_add(1, SeqCst);\n"),
])
