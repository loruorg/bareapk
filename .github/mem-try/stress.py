"""Makes a copy of the source that stresses the collector: each runtime collects garbage all the time, and the memory of dead objects gets a pattern, so a use after the end shows at once. usage: stress.py SOURCE"""
import sys, pathlib
root = pathlib.Path(sys.argv[1])
def r(f, pairs):
    p = root / f; s = p.read_text()
    for a, b in pairs:
        assert s.count(a) == 1, (f, a, s.count(a)); s = s.replace(a, b)
    p.write_text(s)
r("crates/bareapk-vm/src/vm.rs", [("        env.vm().watch_heap();\n", """        env.vm().watch_heap();
        let own = Arc::downgrade(env.vm());
        let _ = std::thread::Builder::new().name("stress".into()).spawn(move || {
            let mut round = 0u32;
            loop {
                let Some(vm) = own.upgrade() else { return };
                if vm.is_over() { return; }
                let start = std::time::Instant::now();
                if let Ok(env) = vm.attach("stress", true) {
                    if round % 4 == 0 { env.collect_garbage() } else { env.collect_new_garbage() }
                }
                drop(vm);
                round = round.wrapping_add(1);
                STRESS_ROUNDS.fetch_add(1, Relaxed);
                std::thread::sleep((start.elapsed() * 2).clamp(std::time::Duration::from_micros(300), std::time::Duration::from_millis(40)));
            }
        });
"""), ("static NEXT_ID: AtomicU64 = AtomicU64::new(1);\n", "static NEXT_ID: AtomicU64 = AtomicU64::new(1);\n/// For the stress program.\npub static STRESS_ROUNDS: AtomicU64 = AtomicU64::new(0);\n")])
sweep = "crates/bareapk-vm/src/mem/heap/sweep.rs"
head = next(l for l in (root / sweep).read_text().splitlines(True) if l.endswith("let state = match used as usize {\n"))
r(sweep, [(head, """                // For the stress program: whoever takes a free line writes zeros first, so the pattern harms only a use after the end.
                for (i, lines) in self.lines_of(block).iter().enumerate() {
                    let free = !lines.load(Relaxed);
                    for bit in 0..64u32 {
                        let line = i as u32 * 64 + bit;
                        if line < LINES as u32 && free >> bit & 1 != 0 {
                            // SAFETY: the line has no living object.
                            unsafe { std::ptr::write_bytes(self.space.at(block + line * LINE), 0xa5, LINE as usize) };
                        }
                    }
                }
""" + head)])
# A heap that gives back what a busy app does not need does it in each round.
idle = "crates/bareapk-vm/src/mem/idle.rs"
if "    fn trim_unused(" in (root / idle).read_text():
    r(idle, [("    fn trim_unused(", "    pub(crate) fn trim_unused(")])
    r("crates/bareapk-vm/src/vm.rs", [("                drop(vm);\n                round = ", "                vm.trim_unused();\n                drop(vm);\n                round = ")])
