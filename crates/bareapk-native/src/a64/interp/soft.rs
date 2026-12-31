//! Floating point arithmetic with the rules of Arm: rounding modes, flags, NaN results, flush to zero.
//!
//! Values are the bits of a half, single or double, in the low end of a `u64`. All results come from exact integer
//! arithmetic. `Status::fast` tells when the unit of the host gives the same bits and the same flags.

use super::super::cpu::*;
use super::super::inst::Round;

/// A binary format.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    exp: u32,
    frac: u32,
}

pub const HALF: Format = Format { exp: 5, frac: 10 };
pub const SINGLE: Format = Format { exp: 8, frac: 23 };
pub const DOUBLE: Format = Format { exp: 11, frac: 52 };

impl Format {
    pub fn of(ty: u8) -> Format {
        match ty {
            0 => SINGLE,
            1 => DOUBLE,
            _ => HALF,
        }
    }

    const fn bias(self) -> i32 {
        (1 << (self.exp - 1)) - 1
    }

    const fn top_exp(self) -> u64 {
        (1 << self.exp) - 1
    }

    pub const fn sign_bit(self) -> u64 {
        1 << (self.exp + self.frac)
    }

    const fn infinity(self) -> u64 {
        self.top_exp() << self.frac
    }

    const fn quiet_bit(self) -> u64 {
        1 << (self.frac - 1)
    }

    pub const fn default_nan(self) -> u64 {
        self.infinity() | self.quiet_bit()
    }

    /// 1.0 times a power of two, for constants.
    const fn power(self, n: i32) -> u64 {
        ((self.bias() + n) as u64) << self.frac
    }

    pub fn is_nan(self, v: u64) -> bool {
        v & !self.sign_bit() > self.infinity()
    }

    fn is_signaling(self, v: u64) -> bool {
        self.is_nan(v) && v & self.quiet_bit() == 0
    }
}

/// Control and flags of one instruction.
pub struct Status {
    pub round: Round,
    /// Round to odd, for `FCVTXN`.
    odd: bool,
    flush: bool,
    default_nan: bool,
    /// See [`FPCR_AH`].
    alternate: bool,
    pub flags: u32,
    /// Inexact is set already, so only results that are not normal numbers can change a flag.
    fast: bool,
}

impl Status {
    pub fn new(cpu: &Cpu) -> Status {
        let round = match cpu.fpcr >> 22 & 3 {
            0 => Round::Nearest,
            1 => Round::Up,
            2 => Round::Down,
            _ => Round::Zero,
        };
        let flush = cpu.fpcr & FPCR_FZ != 0;
        Status {
            round,
            odd: false,
            flush,
            default_nan: cpu.fpcr & FPCR_DN != 0,
            alternate: cpu.fpcr & FPCR_AH != 0,
            flags: cpu.fpsr,
            fast: cpu.fpsr & FPSR_IXC != 0 && round == Round::Nearest && !flush,
        }
    }

    pub fn done(self, cpu: &mut Cpu) {
        cpu.fpsr = self.flags;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    Zero,
    Finite,
    Infinite,
    Nan,
}

/// `sig * 2^exp`, for finite numbers.
#[derive(Clone, Copy, Debug)]
struct Number {
    sign: bool,
    class: Class,
    exp: i32,
    sig: u128,
}

fn unpack(st: &mut Status, f: Format, v: u64) -> Number {
    let sign = v & f.sign_bit() != 0;
    let e = v >> f.frac & f.top_exp();
    let frac = v & ((1 << f.frac) - 1);
    let make = |class, exp, sig| Number { sign, class, exp, sig };
    if e == f.top_exp() {
        return make(if frac == 0 { Class::Infinite } else { Class::Nan }, 0, 0);
    }
    let least = 1 - f.bias() - f.frac as i32;
    if e == 0 {
        if frac == 0 {
            return make(Class::Zero, 0, 0);
        }
        if st.flush && f != HALF {
            st.flags |= FPSR_IDC;
            return make(Class::Zero, 0, 0);
        }
        return make(Class::Finite, least, frac as u128);
    }
    make(Class::Finite, least + e as i32 - 1, (frac | 1 << f.frac) as u128)
}

/// True when the discarded part (`half` is its highest bit, `rest` any lower one) moves the result away from zero.
fn rounds_up(st: &Status, sign: bool, odd: bool, half: bool, rest: bool) -> bool {
    match st.round {
        Round::Nearest => half && (rest || odd),
        Round::Away => half,
        Round::Up => !sign && (half || rest),
        Round::Down => sign && (half || rest),
        Round::Zero => false,
    }
}

/// Rounds `sig * 2^exp` (and something smaller than a unit of `sig`, with `sticky`) to a format.
fn pack(st: &mut Status, f: Format, sign: bool, sig: u128, exp: i32, sticky: bool) -> u64 {
    let s = if sign { f.sign_bit() } else { 0 };
    debug_assert!(sig != 0);
    let top = 127 - sig.leading_zeros() as i32;
    let least_normal = 1 - f.bias();
    let e = exp + top;
    let tiny = e < least_normal;
    if tiny && st.flush && f != HALF {
        st.flags |= FPSR_UFC;
        return s;
    }
    // The exponent of the last bit that the format keeps.
    let unit = e.max(least_normal) - f.frac as i32;
    let drop = unit - exp;
    let (mut kept, half, rest) = if drop <= 0 {
        (sig << -drop, false, sticky)
    } else if drop > 127 {
        (0, false, true)
    } else {
        let half = sig >> (drop - 1) & 1 != 0;
        (sig >> drop, half, sticky || sig & ((1 << (drop - 1)) - 1) != 0)
    };
    let inexact = half || rest;
    if st.odd {
        kept |= inexact as u128;
    } else if rounds_up(st, sign, kept & 1 != 0, half, rest) {
        kept += 1;
    }
    let mut unit = unit;
    if kept >> (f.frac + 1) != 0 {
        kept >>= 1;
        unit += 1;
    }
    let normal = kept >> f.frac != 0;
    let biased = if normal { unit + f.frac as i32 + f.bias() } else { 0 };
    if biased >= f.top_exp() as i32 {
        st.flags |= FPSR_OFC | FPSR_IXC;
        let to_infinity = match st.round {
            _ if st.odd => false,
            Round::Nearest | Round::Away => true,
            Round::Up => !sign,
            Round::Down => sign,
            Round::Zero => false,
        };
        return s | if to_infinity { f.infinity() } else { f.infinity() - 1 };
    }
    if inexact {
        st.flags |= FPSR_IXC;
        if tiny {
            st.flags |= FPSR_UFC;
        }
    }
    s | (biased as u64) << f.frac | kept as u64 & ((1 << f.frac) - 1)
}

/// The NaN that an operation gives for operands of which one is a NaN.
fn pick_nan(st: &mut Status, f: Format, all: &[u64]) -> Option<u64> {
    let signaling = all.iter().copied().find(|&v| f.is_signaling(v));
    if signaling.is_some() {
        st.flags |= FPSR_IOC;
    }
    let v = signaling.filter(|_| !st.alternate).or_else(|| all.iter().copied().find(|&v| f.is_nan(v)))?;
    Some(if st.default_nan { f.default_nan() } else { v | f.quiet_bit() })
}

fn invalid(st: &mut Status, f: Format) -> u64 {
    st.flags |= FPSR_IOC;
    if st.alternate { f.default_nan() | f.sign_bit() } else { f.default_nan() }
}

/// The sum of two numbers that are not both zero, halved with `scale` -1.
fn sum(st: &mut Status, f: Format, a: Number, b: Number, scale: i32) -> u64 {
    // Both with their highest bit at 125, so that a carry has room and close numbers lose no bit.
    let raise = |n: Number| {
        if n.sig == 0 {
            return (n.sign, i32::MIN / 2, 0u128);
        }
        let up = n.sig.leading_zeros() - 2;
        (n.sign, n.exp - up as i32, n.sig << up)
    };
    let (mut a, mut b) = (raise(a), raise(b));
    if (b.1, b.2) > (a.1, a.2) {
        std::mem::swap(&mut a, &mut b);
    }
    let apart = (a.1 as i64 - b.1 as i64) as u64;
    let (small, lost) =
        if apart > 127 { (0, b.2 != 0) } else { (b.2 >> apart, b.2 & ((1u128 << apart) - 1) != 0) };
    let sig = if a.0 == b.0 {
        a.2 + small
    } else {
        // What was cut off makes the difference a little smaller.
        a.2 - small - lost as u128
    };
    if sig == 0 {
        return if st.round == Round::Down { f.sign_bit() } else { 0 };
    }
    pack(st, f, a.0, sig, a.1 + scale, lost)
}

fn double(v: u64) -> f64 {
    f64::from_bits(v)
}

fn single(v: u64) -> f32 {
    f32::from_bits(v as u32)
}

/// Uses the unit of the host when its result is a normal number. The smallest one may come from a smaller value, which is an
/// underflow for Arm.
macro_rules! try_host {
    ($st:expr, $f:expr, |$cast:ident| $e:expr) => {
        if $st.fast {
            if $f == DOUBLE {
                let $cast = double;
                let r: f64 = $e;
                if r.abs() > f64::MIN_POSITIVE && r.is_finite() {
                    return r.to_bits();
                }
            } else if $f == SINGLE {
                let $cast = single;
                let r: f32 = $e;
                if r.abs() > f32::MIN_POSITIVE && r.is_finite() {
                    return r.to_bits() as u64;
                }
            }
        }
    };
}

pub fn neg(f: Format, a: u64) -> u64 {
    a ^ f.sign_bit()
}

pub fn abs(f: Format, a: u64) -> u64 {
    a & !f.sign_bit()
}

pub fn add(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    try_host!(st, f, |v| v(a) + v(b));
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if let Some(n) = pick_nan(st, f, &[a, b]) {
        return n;
    }
    match (x.class, y.class) {
        (Class::Infinite, Class::Infinite) if x.sign != y.sign => invalid(st, f),
        (Class::Infinite, _) => a,
        (_, Class::Infinite) => b,
        (Class::Zero, Class::Zero) => {
            let minus = if x.sign == y.sign { x.sign } else { st.round == Round::Down };
            if minus { f.sign_bit() } else { 0 }
        }
        _ => sum(st, f, x, y, 0),
    }
}

/// `a - b` is not `a + -b` when `b` is a NaN, because the sign of a NaN stays.
pub fn sub(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    if f.is_nan(b) { add(st, f, a, b) } else { add(st, f, a, neg(f, b)) }
}

pub fn mul(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    try_host!(st, f, |v| v(a) * v(b));
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if let Some(n) = pick_nan(st, f, &[a, b]) {
        return n;
    }
    let sign = if x.sign != y.sign { f.sign_bit() } else { 0 };
    match (x.class, y.class) {
        (Class::Infinite, Class::Zero) | (Class::Zero, Class::Infinite) => invalid(st, f),
        (Class::Infinite, _) | (_, Class::Infinite) => sign | f.infinity(),
        (Class::Zero, _) | (_, Class::Zero) => sign,
        _ => pack(st, f, sign != 0, x.sig * y.sig, x.exp + y.exp, false),
    }
}

/// `FMULX`: zero times infinity is 2.
pub fn mulx(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    let (x, y) = (abs(f, a), abs(f, b));
    let zero = |st: &Status, v: u64| v == 0 || (st.flush && v < 1 << f.frac);
    if (zero(st, x) && y == f.infinity()) || (x == f.infinity() && zero(st, y)) {
        let mut quiet = Status { flags: 0, ..*st };
        unpack(&mut quiet, f, a);
        unpack(&mut quiet, f, b);
        st.flags |= quiet.flags;
        return (a ^ b) & f.sign_bit() | f.power(1);
    }
    mul(st, f, a, b)
}

pub fn div(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    try_host!(st, f, |v| v(a) / v(b));
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if let Some(n) = pick_nan(st, f, &[a, b]) {
        return n;
    }
    let sign = if x.sign != y.sign { f.sign_bit() } else { 0 };
    match (x.class, y.class) {
        (Class::Infinite, Class::Infinite) | (Class::Zero, Class::Zero) => invalid(st, f),
        (Class::Infinite, _) => sign | f.infinity(),
        (_, Class::Zero) => {
            st.flags |= FPSR_DZC;
            sign | f.infinity()
        }
        (Class::Zero, _) | (_, Class::Infinite) => sign,
        _ => {
            let up = x.sig.leading_zeros() - 1;
            let n = x.sig << up;
            let q = n / y.sig;
            pack(st, f, sign != 0, q, x.exp - up as i32 - y.exp, n % y.sig != 0)
        }
    }
}

pub fn sqrt(st: &mut Status, f: Format, a: u64) -> u64 {
    try_host!(st, f, |v| v(a).sqrt());
    if let Some(n) = pick_nan(st, f, &[a]) {
        return n;
    }
    let x = unpack(st, f, a);
    match x.class {
        Class::Zero => a & f.sign_bit(),
        _ if x.sign => invalid(st, f),
        Class::Infinite => a,
        _ => {
            let mut up = x.sig.leading_zeros() as i32 - 2;
            // The exponent must be even.
            up -= (x.exp - up) & 1;
            let n = x.sig << up;
            let r = n.isqrt();
            pack(st, f, false, r, (x.exp - up) / 2, r * r != n)
        }
    }
}

/// `a + n * m`, rounded once and multiplied by `2^scale` before that.
fn fused(st: &mut Status, f: Format, a: u64, n: u64, m: u64, scale: i32) -> u64 {
    let (x, y) = (unpack(st, f, n), unpack(st, f, m));
    let z = unpack(st, f, a);
    let no_product =
        matches!((x.class, y.class), (Class::Infinite, Class::Zero) | (Class::Zero, Class::Infinite));
    if let Some(r) = pick_nan(st, f, &[a, n, m]) {
        // Infinity times zero is wrong even when the third operand is a quiet NaN.
        return if no_product && f.is_nan(a) && !f.is_signaling(a) { invalid(st, f) } else { r };
    }
    let sign = x.sign != y.sign;
    if no_product {
        return invalid(st, f);
    }
    let infinite = x.class == Class::Infinite || y.class == Class::Infinite;
    if infinite && z.class == Class::Infinite && z.sign != sign {
        return invalid(st, f);
    }
    if infinite {
        return f.infinity() | if sign { f.sign_bit() } else { 0 };
    }
    if z.class == Class::Infinite {
        return a;
    }
    let empty = x.class == Class::Zero || y.class == Class::Zero;
    if empty && z.class == Class::Zero {
        let minus = if z.sign == sign { sign } else { st.round == Round::Down };
        return if minus { f.sign_bit() } else { 0 };
    }
    let product =
        Number { sign, class: Class::Finite, exp: x.exp + y.exp, sig: if empty { 0 } else { x.sig * y.sig } };
    sum(st, f, product, z, scale)
}

/// `a + n * m` with one rounding.
pub fn mul_add(st: &mut Status, f: Format, a: u64, n: u64, m: u64) -> u64 {
    try_host!(st, f, |v| v(n).mul_add(v(m), v(a)));
    fused(st, f, a, n, m, 0)
}

/// `FRECPS`: `2 - a * b`.
pub fn recps(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    steps(st, f, a, b, f.power(1), f.power(1), 0)
}

/// `FRSQRTS`: `(3 - a * b) / 2`.
pub fn rsqrts(st: &mut Status, f: Format, a: u64, b: u64) -> u64 {
    let half = f.quiet_bit();
    steps(st, f, a, b, f.power(1) | half, f.power(0) | half, -1)
}

fn steps(st: &mut Status, f: Format, a: u64, b: u64, from: u64, special: u64, scale: i32) -> u64 {
    let a = neg(f, a);
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if let Some(n) = pick_nan(st, f, &[a, b]) {
        return n;
    }
    match (x.class, y.class) {
        (Class::Infinite, Class::Zero) | (Class::Zero, Class::Infinite) => special,
        (Class::Infinite, _) | (_, Class::Infinite) => {
            f.infinity() | if x.sign != y.sign { f.sign_bit() } else { 0 }
        }
        _ => fused(st, f, from, a, b, scale),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Max,
    Min,
}

/// `FMAX` and `FMIN`; with `number`, `FMAXNM` and `FMINNM`, for which a quiet NaN means "no value".
pub fn extreme(st: &mut Status, f: Format, a: u64, b: u64, pick: Pick, number: bool) -> u64 {
    let (mut a, mut b) = (a, b);
    if number {
        let quiet = |v| f.is_nan(v) && !f.is_signaling(v);
        let least = if pick == Pick::Max { f.infinity() | f.sign_bit() } else { f.infinity() };
        match (quiet(a), quiet(b)) {
            (true, false) => a = least,
            (false, true) => b = least,
            _ => {}
        }
    }
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if let Some(n) = pick_nan(st, f, &[a, b]) {
        return n;
    }
    // A denormal that was flushed is a zero from here on.
    let clean = |n: Number, v: u64| if n.class == Class::Zero { v & f.sign_bit() } else { v };
    let (a, b) = (clean(x, a), clean(y, b));
    let key = |v: u64| order(f, v);
    let first = match pick {
        Pick::Max => key(a) > key(b),
        Pick::Min => key(a) < key(b),
    };
    if first { a } else { b }
}

/// A number that sorts as the value does, with -0 below +0.
fn order(f: Format, v: u64) -> i64 {
    let m = (v & !f.sign_bit()) as i64;
    if v & f.sign_bit() != 0 { !m } else { m }
}

/// How two values compare. `None` when one is a NaN.
pub fn compare(st: &mut Status, f: Format, a: u64, b: u64, signaling: bool) -> Option<std::cmp::Ordering> {
    let (x, y) = (unpack(st, f, a), unpack(st, f, b));
    if f.is_nan(a) || f.is_nan(b) {
        if signaling || f.is_signaling(a) || f.is_signaling(b) {
            st.flags |= FPSR_IOC;
        }
        return None;
    }
    let key = |n: Number, v: u64| {
        if n.class == Class::Zero { 0 } else { order(f, v) + (v & f.sign_bit() != 0) as i64 }
    };
    Some(key(x, a).cmp(&key(y, b)))
}

/// To another format. With `odd`, inexact results get an odd last bit.
pub fn convert(st: &mut Status, from: Format, to: Format, a: u64, odd: bool) -> u64 {
    let sign = if a & from.sign_bit() != 0 { to.sign_bit() } else { 0 };
    if from.is_nan(a) {
        if from.is_signaling(a) {
            st.flags |= FPSR_IOC;
        }
        if st.default_nan {
            return to.default_nan();
        }
        let frac = a & ((1 << from.frac) - 1);
        let moved =
            if to.frac > from.frac { frac << (to.frac - from.frac) } else { frac >> (from.frac - to.frac) };
        return sign | to.infinity() | to.quiet_bit() | moved;
    }
    let x = unpack(st, from, a);
    match x.class {
        Class::Zero => sign,
        Class::Infinite => sign | to.infinity(),
        _ => {
            st.odd = odd;
            let r = pack(st, to, x.sign, x.sig, x.exp, false);
            st.odd = false;
            r
        }
    }
}

/// To an integer of `width` bits, times `2^fraction`, saturated.
pub fn to_integer(
    st: &mut Status,
    f: Format,
    a: u64,
    round: Round,
    width: u32,
    unsigned: bool,
    fraction: u32,
) -> u64 {
    if f.is_nan(a) {
        st.flags |= FPSR_IOC;
        return 0;
    }
    let x = unpack(st, f, a);
    let most: u128 = if unsigned { (1 << width) - 1 } else { (1 << (width - 1)) - 1 };
    let least: u128 = if unsigned { 0 } else { 1 << (width - 1) };
    let limit = if x.sign { least } else { most };
    let saturated = |st: &mut Status| {
        st.flags |= FPSR_IOC;
        limit
    };
    let magnitude = match x.class {
        Class::Zero => 0,
        Class::Infinite => saturated(st),
        _ => {
            let exp = x.exp + fraction as i32;
            if exp > 70 {
                saturated(st)
            } else {
                let (kept, half, rest) = split(x.sig, exp);
                let up = rounds_up(&Status { round, ..*st }, x.sign, kept & 1 != 0, half, rest);
                let r = kept + up as u128;
                if r > limit {
                    saturated(st)
                } else {
                    if half || rest {
                        st.flags |= FPSR_IXC;
                    }
                    r
                }
            }
        }
    };
    let v = magnitude as u64;
    let v = if x.sign { v.wrapping_neg() } else { v };
    if width == 32 { v as u32 as u64 } else { v }
}

/// The whole part of `sig * 2^exp`, the bit below it, and whether anything is left below that.
fn split(sig: u128, exp: i32) -> (u128, bool, bool) {
    if exp >= 0 {
        return (sig << exp, false, false);
    }
    let drop = -exp as u32;
    if drop > 127 {
        return (0, false, sig != 0);
    }
    (sig >> drop, sig >> (drop - 1) & 1 != 0, sig & ((1 << (drop - 1)) - 1) != 0)
}

/// From an integer, times `2^-fraction`.
pub fn from_integer(st: &mut Status, f: Format, v: u64, width: u32, unsigned: bool, fraction: u32) -> u64 {
    let v = if width == 64 {
        v
    } else if unsigned {
        v as u32 as u64
    } else {
        v as i32 as i64 as u64
    };
    let minus = !unsigned && (v as i64) < 0;
    let m = if minus { v.wrapping_neg() } else { v };
    if m == 0 { 0 } else { pack(st, f, minus, m as u128, -(fraction as i32), false) }
}

/// To a whole number in the same format. `exact` raises the inexact flag.
pub fn round_whole(st: &mut Status, f: Format, a: u64, round: Round, exact: bool) -> u64 {
    if let Some(n) = pick_nan(st, f, &[a]) {
        return n;
    }
    let x = unpack(st, f, a);
    let sign = a & f.sign_bit();
    match x.class {
        Class::Zero => sign,
        Class::Infinite => a,
        _ if x.exp >= 0 => a,
        _ => {
            let (kept, half, rest) = split(x.sig, x.exp);
            let r = kept + rounds_up(&Status { round, ..*st }, x.sign, kept & 1 != 0, half, rest) as u128;
            if exact && (half || rest) {
                st.flags |= FPSR_IXC;
            }
            // A whole number that small fits into the format without rounding.
            if r == 0 { sign } else { pack(st, f, x.sign, r, 0, false) }
        }
    }
}

/// `FRECPE`: 8 bits of `1 / a`.
pub fn reciprocal_estimate(st: &mut Status, f: Format, a: u64) -> u64 {
    if let Some(n) = pick_nan(st, f, &[a]) {
        return n;
    }
    let x = unpack(st, f, a);
    let sign = a & f.sign_bit();
    match x.class {
        Class::Infinite => return sign,
        Class::Zero => {
            st.flags |= FPSR_DZC;
            return sign | f.infinity();
        }
        _ => {}
    }
    let top = 127 - x.sig.leading_zeros() as i32;
    let e = x.exp + top;
    if e < -f.bias() - 1 {
        // The result is too large.
        st.flags |= FPSR_OFC | FPSR_IXC;
        let to_infinity = match st.round {
            Round::Nearest | Round::Away => true,
            Round::Up => sign == 0,
            Round::Down => sign != 0,
            Round::Zero => false,
        };
        return sign | if to_infinity { f.infinity() } else { f.infinity() - 1 };
    }
    if st.flush && f != HALF && e >= f.bias() - 1 {
        st.flags |= FPSR_UFC;
        return sign;
    }
    let scaled = (x.sig << (127 - top) >> 119) as u32;
    let estimate = estimate_reciprocal(scaled);
    // The estimate has 9 bits and stands for a number from 1 to 2, times 2^(-1 - e).
    let mut quiet = Status {
        round: Round::Zero,
        odd: false,
        flush: false,
        default_nan: false,
        alternate: false,
        flags: 0,
        fast: false,
    };
    pack(&mut quiet, f, sign != 0, estimate as u128, -1 - e - 8, false)
}

/// From 256..511, which stands for 0.5 to 1, to 256..511, which stands for 1 to 2.
pub fn estimate_reciprocal(a: u32) -> u32 {
    let a = a * 2 + 1;
    ((1 << 19) / a).div_ceil(2)
}

/// The results of [`estimate_root`]. Apps draw with them, and the search for one takes hundreds of steps.
static ROOTS: [u16; 512] = {
    let mut all = [0; 512];
    let mut from = 128;
    while from < all.len() {
        let a = if from < 256 { from * 2 + 1 } else { ((from >> 1 << 1) + 1) * 2 };
        let mut b = 512;
        while a * (b + 1) * (b + 1) < 1 << 28 {
            b += 1;
        }
        all[from] = b.div_ceil(2) as u16;
        from += 1;
    }
    all
};

/// From 128..511, which stands for 0.25 to 1, to 256..511.
pub fn estimate_root(a: u32) -> u32 {
    ROOTS[a as usize % ROOTS.len()] as u32
}

/// `FRSQRTE`: 8 bits of `1 / sqrt(a)`.
pub fn root_estimate(st: &mut Status, f: Format, a: u64) -> u64 {
    if let Some(n) = pick_nan(st, f, &[a]) {
        return n;
    }
    let x = unpack(st, f, a);
    let sign = a & f.sign_bit();
    match x.class {
        Class::Zero => {
            st.flags |= FPSR_DZC;
            return sign | f.infinity();
        }
        _ if x.sign => return invalid(st, f),
        Class::Infinite => return 0,
        _ => {}
    }
    let top = 127 - x.sig.leading_zeros() as i32;
    let e = x.exp + top;
    // An even exponent for a number from 0.25 to 1.
    let odd = (e + f.bias()) & 1 != 0;
    let scaled = (x.sig << (127 - top) >> if odd { 120 } else { 119 }) as u32;
    // With an odd exponent the number is one half of the significand.
    let estimate = estimate_root(scaled);
    let power = (3 * f.bias() - 1 - (e + f.bias())).div_euclid(2) - f.bias();
    f.power(power) | ((estimate & 0xff) as u64) << (f.frac - 8)
}

/// `FRECPX`: a power of two near the reciprocal.
pub fn exponent_reciprocal(st: &mut Status, f: Format, a: u64) -> u64 {
    if let Some(n) = pick_nan(st, f, &[a]) {
        return n;
    }
    unpack(st, f, a);
    let e = a >> f.frac & f.top_exp();
    let new = if e == 0 { f.top_exp() - 1 } else { !e & f.top_exp() };
    a & f.sign_bit() | new << f.frac
}
