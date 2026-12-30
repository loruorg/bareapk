//! Makes methods out of random numbers. They end, they call each other, and most of them throw something now and then.
//!
//! Registers keep their type, because that is all that the verifier of a phone would allow:
//! v0, v1 and v3 `int`, v2 an object that the method mostly keeps for itself, v4 and v6 `long`, v8 and v9 `float`, v10 and v12 `double`, v14 `int[]`, v15 an object, v16 to v18 counters
//! of loops, v19 and v28 for short use, v20 to v27 arguments of calls. The arguments come in v24 to v31.

use crate::support::{Class, Handler, Index, Method, Used};

const METHODS: usize = 24;
pub const PARAMS: &[&str] = &["I", "J", "F", "D", "[I", "LG;"];
const RETURNS: [&str; 4] = ["J", "I", "F", "D"];
pub const NAMES: [&str; METHODS] = [
    "m00", "m01", "m02", "m03", "m04", "m05", "m06", "m07", "m08", "m09", "m10", "m11", "m12", "m13", "m14",
    "m15", "m16", "m17", "m18", "m19", "m20", "m21", "m22", "m23",
];

pub fn returns(method: usize) -> &'static str {
    RETURNS[method % 4]
}

/// Fields of the class `G`, which has a static and a normal one of each type, and arrays in static ones.
pub const FIELDS: [(&str, &str); 9] = [
    ("i", "I"),
    ("j", "J"),
    ("f", "F"),
    ("d", "D"),
    ("z", "Z"),
    ("b", "B"),
    ("c", "C"),
    ("s", "S"),
    ("o", "LG;"),
];
pub const STATICS: [(&str, &str); 9] = [
    ("si", "I"),
    ("sj", "J"),
    ("sf", "F"),
    ("sd", "D"),
    ("sz", "Z"),
    ("sb", "B"),
    ("sc", "C"),
    ("ss", "S"),
    ("so", "LG;"),
];
pub const ARRAYS: [(&str, &str); 7] =
    [("aj", "[J"), ("ad", "[D"), ("az", "[Z"), ("ab", "[B"), ("ac", "[C"), ("as", "[S"), ("ao", "[LG;")];

/// Each method takes one of it when it starts, and without any it returns at once. So all programs end soon.
pub const FUEL: (&str, &str) = ("fuel", "I");

const THROWN: [&str; 4] = [
    "Ljava/lang/ArithmeticException;",
    "Ljava/lang/ArrayIndexOutOfBoundsException;",
    "Ljava/lang/NullPointerException;",
    "Ljava/lang/RuntimeException;",
];

/// Methods of the platform that become machine instructions, or natives that are called on a short way.
const PLATFORM: &[Used] = &[
    ("Ljava/lang/Math;", "abs", "I", &["I"]),
    ("Ljava/lang/Integer;", "bitCount", "I", &["I"]),
    ("Ljava/lang/Integer;", "numberOfLeadingZeros", "I", &["I"]),
    ("Ljava/lang/Integer;", "numberOfTrailingZeros", "I", &["I"]),
    ("Ljava/lang/Integer;", "reverseBytes", "I", &["I"]),
    ("Ljava/lang/Integer;", "rotateLeft", "I", &["I", "I"]),
    ("Ljava/lang/Math;", "max", "I", &["I", "I"]),
    ("Ljava/lang/Math;", "floorMod", "I", &["I", "I"]),
    ("Ljava/lang/Long;", "bitCount", "I", &["J"]),
    ("Ljava/lang/Long;", "numberOfTrailingZeros", "I", &["J"]),
    ("Ljava/lang/Math;", "multiplyHigh", "J", &["J", "J"]),
    ("Ljava/lang/Math;", "sqrt", "D", &["D"]),
    ("Ljava/lang/Math;", "floor", "D", &["D"]),
    ("Ljava/lang/Math;", "ceil", "D", &["D"]),
    ("Ljava/lang/Math;", "rint", "D", &["D"]),
    ("Ljava/lang/Math;", "min", "D", &["D", "D"]),
    ("Ljava/lang/Math;", "abs", "F", &["F"]),
    ("Ljava/lang/Math;", "max", "F", &["F", "F"]),
    ("Ljava/util/function/IntBinaryOperator;", "applyAsInt", "I", &["I", "I"]),
];
const INTERFACE: usize = 18;

struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let x = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ x >> 31
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
    /// A small number, a limit of a type, or anything.
    fn int(&mut self) -> i32 {
        match self.below(5) {
            0 => self.below(9) as i32 - 4,
            1 => self.one(&[i32::MAX, i32::MIN, 0xffff, -128, 255, 1 << 16]),
            2 => self.next() as i16 as i32,
            _ => self.next() as i32,
        }
    }
}

type Label = usize;
/// Types and where their handlers are.
type Handlers = Vec<(Option<&'static str>, Label)>;

struct Writer<'a> {
    n: Numbers,
    ix: Option<&'a Index>,
    method: usize,
    code: Vec<u16>,
    labels: Vec<u32>,
    /// Instruction, place of its offset, target, and if the offset has 32 bits.
    jumps: Vec<(usize, usize, Label, bool)>,
    tries: Vec<(u32, u16, Handlers)>,
    /// Switches: the instruction, its label, and the data without the targets.
    payloads: Vec<(Label, usize, Vec<u16>, Vec<Label>)>,
    in_try: bool,
    /// A register that counts a loop, which nothing else uses.
    counter: Option<u16>,
    left: i32,
}

const INTS: [u16; 3] = [0, 1, 3];
/// An object that few instructions let go out of the method, so the compiler can often do without it.
const LOCAL: u16 = 2;
const LONGS: [u16; 2] = [4, 6];
const FLOATS: [u16; 2] = [8, 9];
const DOUBLES: [u16; 2] = [10, 12];
const ARRAY: u16 = 14;
const OBJECT: u16 = 15;
const COUNTERS: [u16; 3] = [16, 17, 18];
const SHORT: u16 = 19;
const SHORT2: u16 = 28;
const CALL: u16 = 20;

impl Writer<'_> {
    fn label(&mut self) -> Label {
        self.labels.push(u32::MAX);
        self.labels.len() - 1
    }
    fn here(&mut self, l: Label) {
        self.labels[l] = self.code.len() as u32;
    }
    fn emit(&mut self, units: &[u16]) {
        self.code.extend(units);
    }
    /// An instruction whose second unit is a distance.
    fn jump(&mut self, first: u16, to: Label) {
        self.jumps.push((self.code.len(), self.code.len() + 1, to, false));
        self.emit(&[first, 0]);
    }
    fn goto(&mut self, to: Label) {
        self.jump(0x29, to);
    }
    fn field(&self, class: &str, name: &str) -> u16 {
        let find = |ix: &Index| ix.fields.iter().position(|f| f.0 == class && f.1 == name).unwrap() as u16;
        self.ix.map_or(0, find)
    }
    fn method(&self, class: &str, name: &str, ret: &str, params: &[&str]) -> u16 {
        let find = |ix: &Index| {
            let is = |m: &(String, usize, String)| {
                let proto = &ix.protos[m.1];
                m.0 == class && m.2 == name && proto.0 == ret && proto.1 == params
            };
            ix.methods.iter().position(is).unwrap() as u16
        };
        self.ix.map_or(0, find)
    }
    fn ty(&self, name: &str) -> u16 {
        self.ix.map_or(0, |ix| ix.ty(name))
    }

    /// Registers that hold values of a type.
    fn of(&mut self, ty: &str) -> u16 {
        match ty {
            "J" => self.n.one(&LONGS),
            "F" => self.n.one(&FLOATS),
            "D" => self.n.one(&DOUBLES),
            _ => {
                let v = self.n.one(&INTS);
                let other = INTS.iter().copied().find(|i| Some(*i) != self.counter);
                if Some(v) == self.counter { other.unwrap_or(v) } else { v }
            }
        }
    }
    fn is_wide(ty: &str) -> bool {
        matches!(ty, "J" | "D")
    }

    /// vA = vB op vC, or the form with two registers, for types from the first code of a group on.
    fn binary(&mut self, first: u16, two: u16, count: u16, to: &str, right: &str) {
        let op = self.n.below(count.into()) as u16;
        let (a, b, c) = (self.of(to), self.of(to), self.of(right));
        if self.n.below(3) == 0 {
            self.emit(&[(two + op) | a << 8 | c << 12]);
        } else {
            self.emit(&[(first + op) | a << 8, b | c << 8]);
        }
    }

    fn compute(&mut self) {
        let (a, b) = (self.of("I"), self.of("I"));
        match self.n.below(15) {
            0..=2 => self.binary(0x90, 0xb0, 11, "I", "I"),
            3 => {
                let v = self.n.int() as u16;
                let op = self.n.below(8) as u16;
                self.emit(&[(0xd0 + op) | a << 8 | b << 12, v]);
            }
            4 => {
                let v = self.n.int() as u16;
                let op = self.n.below(11) as u16;
                self.emit(&[(0xd8 + op) | a << 8, b | v << 8]);
            }
            5 => self.binary(0x9b, 0xbb, 8, "J", "J"),
            6 => self.binary(0xa3, 0xc3, 3, "J", "I"),
            7 => self.binary(0xa6, 0xc6, 5, "F", "F"),
            8 => self.binary(0xab, 0xcb, 5, "D", "D"),
            9 | 10 => {
                // Conversions, negations and moves.
                let list: [(u16, &str, &str); 27] = [
                    (0x7b, "I", "I"),
                    (0x7c, "I", "I"),
                    (0x7d, "J", "J"),
                    (0x7e, "J", "J"),
                    (0x7f, "F", "F"),
                    (0x80, "D", "D"),
                    (0x81, "J", "I"),
                    (0x82, "F", "I"),
                    (0x83, "D", "I"),
                    (0x84, "I", "J"),
                    (0x85, "F", "J"),
                    (0x86, "D", "J"),
                    (0x87, "I", "F"),
                    (0x88, "J", "F"),
                    (0x89, "D", "F"),
                    (0x8a, "I", "D"),
                    (0x8b, "J", "D"),
                    (0x8c, "F", "D"),
                    (0x8d, "I", "I"),
                    (0x8e, "I", "I"),
                    (0x8f, "I", "I"),
                    (0x01, "I", "I"),
                    (0x04, "J", "J"),
                    (0x01, "F", "F"),
                    (0x04, "D", "D"),
                    (0x81, "J", "I"),
                    (0x01, "I", "I"),
                ];
                let (op, to, from) = self.n.one(&list);
                let (a, b) = (self.of(to), self.of(from));
                self.emit(&[op | a << 8 | b << 12]);
            }
            11 => {
                let (op, ty) = self.n.one(&[(0x2d, "F"), (0x2e, "F"), (0x2f, "D"), (0x30, "D"), (0x31, "J")]);
                let (b, c) = (self.of(ty), self.of(ty));
                self.emit(&[op | a << 8, b | c << 8]);
            }
            12 => {
                let v = self.n.int();
                self.emit(&[0x14 | a << 8, v as u16, (v >> 16) as u16]);
            }
            13 => {
                let (l, v) = (self.of("J"), self.n.next());
                match self.n.below(3) {
                    0 => self.emit(&[0x16 | l << 8, v as u16]),
                    1 => self.emit(&[0x19 | l << 8, v as u16]),
                    _ => self.emit(&[
                        0x18 | l << 8,
                        v as u16,
                        (v >> 16) as u16,
                        (v >> 32) as u16,
                        (v >> 48) as u16,
                    ]),
                }
            }
            _ => {
                let (f, d) = (self.of("F"), self.of("D"));
                let v = self.n.one(&[0.5f32, -1.0, 3.75e9, f32::NAN, f32::INFINITY, -0.0, 1e-40]).to_bits();
                let w =
                    self.n.one(&[0.1f64, -1.0, 1e300, f64::NAN, f64::NEG_INFINITY, -0.0, 9.3e18]).to_bits();
                self.emit(&[0x14 | f << 8, v as u16, (v >> 16) as u16]);
                self.emit(&[0x18 | d << 8, w as u16, (w >> 16) as u16, (w >> 32) as u16, (w >> 48) as u16]);
            }
        }
    }

    /// Puts an index into the short register. Most are inside of the arrays, which have eight elements.
    fn index(&mut self) -> u16 {
        if let Some(counter) = self.counter.filter(|_| self.n.0 % 8 < 6) {
            // The counter of a loop itself, or a number near it.
            if self.n.below(3) > 0 {
                return counter;
            }
            let distance = self.n.below(5) as i8 - 2;
            self.emit(&[0xd8 | SHORT << 8, counter | u16::from(distance as u8) << 8]);
            return SHORT;
        }
        let i = self.of("I");
        if self.n.below(12) == 0 {
            return i;
        }
        self.emit(&[0xdd | SHORT << 8, i | 7 << 8]);
        SHORT
    }

    /// The verifier lets no other number than 0 and 1 into a `boolean`.
    fn make_boolean(&mut self, v: u16) {
        self.emit(&[0xdd | v << 8, v | 1 << 8]);
    }

    fn memory(&mut self) {
        match self.n.below(10) {
            0..=2 => {
                let (i, v) = (self.index(), self.of("I"));
                let op = self.n.one(&[0x44, 0x4b]);
                self.emit(&[op | v << 8, ARRAY | i << 8]);
            }
            3 => {
                let v = self.of("I");
                self.emit(&[0x21 | v << 8 | ARRAY << 12]);
            }
            4 | 5 => {
                // An array out of a static field.
                let n = self.n.below(ARRAYS.len());
                let (name, ty) = ARRAYS[n];
                let (field, i) = (self.field("LG;", name), self.index());
                self.emit(&[0x62 | SHORT2 << 8, field]);
                let (op, v) = match ty {
                    "[J" => (0x45, self.of("J")),
                    "[D" => (0x45, self.of("D")),
                    "[Z" => (0x47, self.of("I")),
                    "[B" => (0x48, self.of("I")),
                    "[C" => (0x49, self.of("I")),
                    "[S" => (0x4a, self.of("I")),
                    _ => (0x46, OBJECT),
                };
                let is_write = self.n.below(2) * 7;
                if ty == "[Z" && is_write != 0 {
                    self.make_boolean(v);
                }
                self.emit(&[(op + is_write as u16) | v << 8, SHORT2 | i << 8]);
            }
            _ => {
                let is_static = self.n.below(3) == 0;
                let n = self.n.below(9);
                let (name, ty) = if is_static { STATICS[n] } else { FIELDS[n] };
                let kind = match ty {
                    "I" | "F" => 0,
                    "J" | "D" => 1,
                    "Z" => 3,
                    "B" => 4,
                    "C" => 5,
                    "S" => 6,
                    _ => 2,
                };
                let v = if kind == 2 { OBJECT } else { self.of(ty) };
                let (write, field) = (self.n.below(2) as u16 * 7, self.field("LG;", name));
                if ty == "Z" && write != 0 {
                    self.make_boolean(v);
                }
                if is_static {
                    self.emit(&[(0x60 + kind + write) | v << 8, field]);
                } else {
                    let object = self.n.one(&[OBJECT, LOCAL, LOCAL]);
                    self.emit(&[(0x52 + kind + write) | v << 8 | object << 12, field]);
                }
            }
        }
    }

    /// Copies arguments behind each other and calls with `invoke-*/range`.
    fn call(&mut self) {
        let result = |w: &mut Self, ty: &str| {
            let to = w.of(ty);
            w.emit(&[if Self::is_wide(ty) { 0x0b } else { 0x0a } | to << 8]);
        };
        match self.n.below(6) {
            0 | 1 if self.method > 0 => {
                // Mostly one of the last ones, so that the calls do not become too many.
                let to = self.n.below(self.method);
                let mut at = CALL;
                for ty in PARAMS {
                    let (op, from) = match *ty {
                        "[I" => (0x08, ARRAY),
                        "LG;" => (0x08, OBJECT),
                        ty if Self::is_wide(ty) => (0x05, self.of(ty)),
                        ty => (0x02, self.of(ty)),
                    };
                    self.emit(&[op | at << 8, from]);
                    at += 1 + u16::from(Self::is_wide(ty));
                }
                let method = self.method("LGen;", NAMES[to], returns(to), PARAMS);
                self.emit(&[0x77 | (at - CALL) << 8, method, CALL]);
                if self.n.below(4) > 0 {
                    result(self, returns(to));
                }
            }
            2 => {
                let method = self.method("LG;", "twist", "I", &["I"]);
                let i = self.of("I");
                let object = self.n.one(&[OBJECT, LOCAL]);
                self.emit(&[0x6e | 2 << 12, method, object | i << 4]);
                result(self, "I");
            }
            3 => {
                let (class, name, ret, params) = PLATFORM[INTERFACE];
                let method = self.method(class, name, ret, params);
                let (i, k) = (self.of("I"), self.of("I"));
                let object = self.n.one(&[OBJECT, LOCAL]);
                self.emit(&[0x72 | 3 << 12, method, object | i << 4 | k << 8]);
                result(self, "I");
            }
            _ => {
                let (class, name, ret, params) = PLATFORM[self.n.below(INTERFACE)];
                let method = self.method(class, name, ret, params);
                let (mut list, mut count) = (0, 0);
                for ty in params {
                    let from = self.of(ty);
                    list |= from << (count * 4);
                    count += 1;
                    if Self::is_wide(ty) {
                        list |= (from + 1) << (count * 4);
                        count += 1;
                    }
                }
                self.emit(&[0x71 | count << 12, method, list]);
                result(self, ret);
            }
        }
    }

    /// Something with the object of the method itself.
    fn local(&mut self, depth: usize) {
        let v = self.of("I");
        let ty = self.n.one(&["LG;", "LG2;"]);
        let ty = self.ty(ty);
        // A new object in a branch or a loop meets the old one later, and then both need memory.
        match self.n.below(if depth == 0 { 9 } else { 24 }) {
            0..=4 => self.emit(&[0x22 | LOCAL << 8, ty]),
            5 => self.emit(&[0x07 | LOCAL << 8 | OBJECT << 12]),
            6 => self.emit(&[0x07 | OBJECT << 8 | LOCAL << 12]),
            7 => self.emit(&[0x12 | LOCAL << 8]),
            8..=11 => self.emit(&[0x20 | v << 8 | LOCAL << 12, ty]),
            12..=14 => {
                let ty = self.ty("LG;");
                self.emit(&[0x1f | LOCAL << 8, ty]);
            }
            15 => self.emit(&[0x1f | LOCAL << 8, ty]),
            16..=19 => {
                // Another name for the object, and a field through it.
                let field = self.field("LG;", "i");
                let op = self.n.one(&[0x52, 0x59]);
                self.emit(&[0x08 | SHORT2 << 8, OBJECT, 0x07 | OBJECT << 8 | LOCAL << 12]);
                self.emit(&[op | v << 8 | OBJECT << 12, field, 0x08 | OBJECT << 8, SHORT2]);
            }
            _ => self.emit(&[0x1d | LOCAL << 8, 0x1e | LOCAL << 8]),
        }
    }

    fn object(&mut self, depth: usize) {
        if self.n.below(2) == 0 {
            return self.local(depth);
        }
        let v = self.of("I");
        match self.n.below(6) {
            0 => {
                let ty = self.n.one(&["LG;", "LG2;", "Ljava/lang/String;", "Ljava/lang/Runnable;"]);
                let ty = self.ty(ty);
                self.emit(&[0x20 | v << 8 | OBJECT << 12, ty]);
            }
            1 if self.n.below(4) == 0 => {
                let ty = self.ty("LG2;");
                self.emit(&[0x1f | OBJECT << 8, ty]);
            }
            2 => {
                let ty = self.n.one(&["LG;", "LG2;"]);
                let ty = self.ty(ty);
                self.emit(&[0x22 | OBJECT << 8, ty]);
            }
            3 => {
                let ty = self.ty("[I");
                self.emit(&[0xdd | SHORT << 8, v | 15 << 8, 0x02 | v << 8, SHORT]);
                self.emit(&[0x23 | ARRAY << 8 | v << 12, ty]);
            }
            4 => {
                let (ty, k) = (self.ty("[I"), self.of("I"));
                self.emit(&[0x24 | 3 << 12, ty, v | k << 4 | v << 8, 0x0c | ARRAY << 8]);
            }
            _ => self.emit(&[0x1d | OBJECT << 8, 0x1e | OBJECT << 8]),
        }
    }

    /// The first unit of a random comparison that jumps.
    fn condition(&mut self) -> u16 {
        let (a, b) = (self.of("I"), self.of("I"));
        match self.n.below(16) {
            0..=6 => (0x32 + self.n.below(6) as u16) | a << 8 | b << 12,
            7..=12 => (0x38 + self.n.below(6) as u16) | a << 8,
            13 => (0x32 + self.n.below(2) as u16) | LOCAL << 8 | OBJECT << 12,
            _ => (0x38 + self.n.below(2) as u16) | self.n.one(&[ARRAY, OBJECT, LOCAL]) << 8,
        }
    }

    fn block(&mut self, depth: usize, loops: usize) {
        for _ in 0..1 + self.n.below(6) {
            self.left -= 1;
            if self.left < 0 {
                return;
            }
            match self.n.below(if depth < 5 { 24 } else { 16 }) {
                0..=6 => self.compute(),
                7..=11 => self.memory(),
                12 | 13 => self.call(),
                14 | 15 => self.object(depth),
                16..=18 => {
                    let (other, end) = (self.label(), self.label());
                    let test = self.condition();
                    self.jump(test, other);
                    self.block(depth + 1, loops);
                    if self.n.below(2) == 0 {
                        self.goto(end);
                        self.here(other);
                        self.block(depth + 1, loops);
                    } else {
                        self.here(other);
                    }
                    self.here(end);
                }
                19 if loops < COUNTERS.len() && self.counter.is_none() => self.count_up(depth, loops),
                19 | 20 if loops < COUNTERS.len() => self.repeat(depth, loops),
                21 => self.switch(depth, loops),
                22 | 23 if !self.in_try => self.guarded(depth, loops),
                _ => self.compute(),
            }
        }
    }

    fn repeat(&mut self, depth: usize, loops: usize) {
        let (counter, head, end) = (COUNTERS[loops], self.label(), self.label());
        let times = 1 + self.n.below(if loops == 0 { 40 } else { 6 }) as u16;
        self.emit(&[0x13 | counter << 8, times]);
        self.here(head);
        // The end is at the head of the loop or at its tail, and some loops have a second way out.
        let at_head = self.n.below(2) == 0;
        if at_head {
            self.jump(0x38 | counter << 8, end);
        }
        self.block(depth + 1, loops + 1);
        if self.n.below(4) == 0 {
            let test = self.condition();
            self.jump(test, end);
            self.block(depth + 1, loops + 1);
        }
        self.emit(&[0xd8 | counter << 8, counter | 0xff00]);
        if at_head {
            self.goto(head);
        } else {
            self.jump(0x39 | counter << 8, head);
        }
        self.here(end);
    }

    /// A loop as `for (i = a; i < b; i += c)`. The limit can be the length of an array, and the body can change it.
    fn count_up(&mut self, depth: usize, loops: usize) {
        let (rounds, head, end) = (COUNTERS[loops], self.label(), self.label());
        let (i, limit) = (self.of("I"), self.of("I"));
        let start = self.n.below(4) as u16;
        let step = if self.n.below(3) == 0 { 2 + self.n.below(3) as u16 } else { 1 };
        // Without this the loop could go on for a long time.
        let count = 12 + self.n.below(30) as u16;
        self.emit(&[0x13 | rounds << 8, count]);
        let is_length = self.n.below(3) > 0;
        if is_length && i != limit {
            self.emit(&[0x21 | limit << 8 | ARRAY << 12]);
        }
        self.emit(&[0x12 | i << 8 | (start.wrapping_sub(1) & 15) << 12]);
        self.here(head);
        let test = if self.n.below(4) == 0 { 0x36 } else { 0x35 };
        self.jump(test | i << 8 | limit << 12, end);
        self.counter = Some(i);
        // Only small loops that call nothing are copied by the compiler.
        if self.n.below(2) == 0 {
            self.block(depth + 1, loops + 1);
        } else {
            (0..self.n.below(4)).for_each(|_| self.compute());
        }
        for _ in 0..1 + self.n.below(3) {
            self.memory();
        }
        self.counter = None;
        self.emit(&[0xd8 | rounds << 8, rounds | 0xff00]);
        self.jump(0x38 | rounds << 8, end);
        self.emit(&[0xd8 | i << 8, i | step << 8]);
        self.goto(head);
        self.here(end);
    }

    fn switch(&mut self, depth: usize, loops: usize) {
        let (v, end, data) = (self.of("I"), self.label(), self.label());
        let targets: Vec<Label> = (0..1 + self.n.below(4)).map(|_| self.label()).collect();
        let is_packed = self.n.below(2) == 0;
        let at = self.code.len();
        self.emit(&[if is_packed { 0x2b } else { 0x2c } | v << 8, 0, 0]);
        let first = self.n.below(5) as i32 - 2;
        let mut head = vec![if is_packed { 0x100 } else { 0x200 }, targets.len() as u16];
        for i in 0..if is_packed { 1 } else { targets.len() as i32 } {
            let key = first + i * 3;
            head.extend([key as u16, (key >> 16) as u16]);
        }
        self.payloads.push((data, at, head, targets.clone()));
        self.block(depth + 1, loops);
        for t in targets {
            if self.n.below(4) > 0 {
                self.goto(end);
            }
            self.here(t);
            self.block(depth + 1, loops);
        }
        self.here(end);
    }

    fn guarded(&mut self, depth: usize, loops: usize) {
        let (end, start) = (self.label(), self.code.len() as u32);
        self.in_try = true;
        self.block(depth + 1, loops);
        self.in_try = false;
        let count = self.code.len() as u32 - start;
        self.goto(end);
        let mut list = vec![(Some(self.n.one(&THROWN)), self.label())];
        if self.n.below(2) == 0 {
            list.push((None, self.label()));
        }
        for (_, l) in list.clone() {
            self.here(l);
            if self.n.below(2) == 0 {
                self.emit(&[0x0d | SHORT2 << 8]);
            }
            self.block(depth + 1, loops);
            self.goto(end);
        }
        if count > 0 {
            self.tries.push((start, count as u16, list));
        }
        self.here(end);
    }

    fn finish_with(&mut self, ret: &str) {
        let v = self.of(ret);
        self.emit(&[if Self::is_wide(ret) { 0x10 } else { 0x0f } | v << 8]);
    }

    /// Puts all registers into static fields, so that a wrong one shows, and returns.
    fn finish(&mut self) {
        for (op, from, name) in [(0x67, 1, "si"), (0x68, 6, "sj"), (0x67, 9, "sf"), (0x68, 12, "sd")] {
            let field = self.field("LG;", name);
            self.emit(&[op | from << 8, field]);
        }
        self.finish_with(returns(self.method));
        for (data, at, head, targets) in std::mem::take(&mut self.payloads) {
            if !self.code.len().is_multiple_of(2) {
                self.emit(&[0]);
            }
            self.here(data);
            self.jumps.push((at, at + 1, data, true));
            self.emit(&head);
            for t in targets {
                self.jumps.push((at, self.code.len(), t, true));
                self.emit(&[0, 0]);
            }
        }
        for (from, place, to, is_long) in std::mem::take(&mut self.jumps) {
            let distance = self.labels[to] as i32 - from as i32;
            self.code[place] = distance as u16;
            if is_long {
                self.code[place + 1] = (distance >> 16) as u16;
            } else {
                assert_eq!(i32::from(distance as i16), distance, "a method became too long");
            }
        }
    }
}

fn method(seed: u64, method: usize, ix: Option<&Index>) -> Method {
    let mut w = Writer {
        n: Numbers(seed.wrapping_mul(1_000_003).wrapping_add(method as u64)),
        ix,
        method,
        code: Vec::new(),
        labels: Vec::new(),
        jumps: Vec::new(),
        tries: Vec::new(),
        payloads: Vec::new(),
        in_try: false,
        counter: None,
        left: 60,
    };
    // The arguments go to the registers that short instructions reach. The others get numbers.
    w.emit(&[
        0x02,
        24,
        0x05 | 4 << 8,
        25,
        0x02 | 8 << 8,
        27,
        0x05 | 10 << 8,
        28,
        0x08 | 14 << 8,
        30,
        0x08 | 15 << 8,
        31,
    ]);
    let v = w.n.int();
    let ty = w.ty("LG;");
    w.emit(&[0x13 | 1 << 8, v as u16, 0x22 | LOCAL << 8, ty, 0x01 | 3 << 8, 0x16 | 6 << 8, v as u16]);
    w.emit(&[0x01 | 9 << 8 | 8 << 12, 0x04 | 12 << 8 | 10 << 12]);
    let (fuel, go) = (w.field("LG;", FUEL.0), w.label());
    w.emit(&[0x60 | SHORT << 8, fuel, 0xd8 | SHORT << 8, SHORT | 0xff00, 0x67 | SHORT << 8, fuel]);
    w.jump(0x3c | SHORT << 8, go);
    w.finish_with(returns(method));
    w.here(go);
    while w.left > 0 {
        w.block(0, 0);
    }
    w.finish();
    let mut tries: Vec<(u32, u16, Vec<Handler>)> = Vec::new();
    for (start, count, list) in &w.tries {
        tries.push((*start, *count, list.iter().map(|(ty, l)| (*ty, w.labels[*l])).collect()));
    }
    tries.sort_by_key(|t| t.0);
    Method {
        name: NAMES[method],
        ret: returns(method),
        params: PARAMS,
        access: 9,
        registers: 32,
        ins: 8,
        code: w.code,
        tries,
        debug: Vec::new(),
    }
}

/// The classes of a program. Without an index the code has zeros in the places of its indexes.
fn classes(seed: u64, ix: Option<&Index>) -> Vec<Class> {
    let small = |name, params, ins, code: &[u16]| Method {
        name,
        ret: "I",
        params,
        access: 1,
        registers: ins + 1,
        ins,
        code: code.to_vec(),
        tries: Vec::new(),
        debug: Vec::new(),
    };
    let class = |name, parent, methods| Class {
        name,
        parent,
        interfaces: &["Ljava/util/function/IntBinaryOperator;"],
        static_fields: Vec::new(),
        fields: Vec::new(),
        methods,
        static_values: Vec::new(),
        annotation: None,
    };
    let field = ix.map_or(0, |ix| ix.fields.iter().position(|f| f.0 == "LG;" && f.1 == "i").unwrap() as u16);
    let mut g = class(
        "LG;",
        "Ljava/lang/Object;",
        vec![
            // return this.i * v + 1
            small("twist", &["I"], 2, &[0x0052 | 1 << 12, field, 0x20b2, 0x00d8, 0x0100, 0x000f]),
            // return a - b
            small("applyAsInt", &["I", "I"], 3, &[0x0091, 0x0302, 0x000f]),
        ],
    );
    g.fields = FIELDS.to_vec();
    g.static_fields = STATICS.iter().chain(&ARRAYS).chain(&[FUEL]).copied().collect();
    let g2 = class(
        "LG2;",
        "LG;",
        vec![
            // this.i = v; return v ^ 5
            small("twist", &["I"], 2, &[0x0059 | 2 << 8 | 1 << 12, field, 0x00df, 0x0502, 0x000f]),
            // return a / b
            small("applyAsInt", &["I", "I"], 3, &[0x0093, 0x0302, 0x000f]),
        ],
    );
    let mut gen_ = class("LGen;", "Ljava/lang/Object;", (0..METHODS).map(|m| method(seed, m, ix)).collect());
    gen_.interfaces = &[];
    vec![g, g2, gen_]
}

/// A DEX file for a number. The same number always gives the same file.
pub fn dex(seed: u64) -> Vec<u8> {
    let extra: Vec<&str> =
        THROWN.iter().copied().chain(["Ljava/lang/String;", "Ljava/lang/Runnable;"]).collect();
    let (_, ix) = crate::support::write_with(&classes(seed, None), &extra, PLATFORM);
    crate::support::write_with(&classes(seed, Some(&ix)), &extra, PLATFORM).0
}
