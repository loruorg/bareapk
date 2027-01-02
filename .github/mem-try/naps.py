"""For a copy of the source: the scripts of the apps leave the app alone for 5 s before each third step. It falls asleep meanwhile, and
the step touches what was packed. usage: naps.py SOURCE"""
import sys
p = sys.argv[1] + "/xtask/src/apps/player.rs"; s = open(p).read()
a = "            What::Do { name, arguments } => {\n                // An app that still moves takes a tap at the wrong place.\n"
assert s.count(a) == 1
s = s.replace(a, """            What::Do { name, arguments } => {
                if self.app.is_some() && step.line % 3 == 0 {
                    std::thread::sleep(Duration::from_secs(5));
                }
                // An app that still moves takes a tap at the wrong place.
""")
open(p, "w").write(s)
