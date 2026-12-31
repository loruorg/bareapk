//! Ways between Rust and machine code.
//!
//! Machine code passes arguments as the System V convention does, on each system: the environment and the method, then each
//! number in the next free register of its kind, and the others on the stack, 8 bytes each. Every function keeps a frame
//! pointer, which leads to that of its caller and to the address where it goes on there. Machine code writes nothing down when
//! it calls. A bridge into Rust code leaves a record with its frame pointer, and from there [`walk`](super::walk) finds all
//! activations. After an exception a bridge returns to the landing place of the machine code.

use crate::Env;
use crate::class::Method;

#[cfg(target_arch = "aarch64")]
#[path = "arm64.rs"]
mod asm;
#[cfg(target_arch = "riscv64")]
#[path = "riscv64.rs"]
mod asm;
#[cfg(target_arch = "x86_64")]
#[path = "x64.rs"]
mod asm;
#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
#[path = "none.rs"]
mod asm;

pub(crate) use asm::{enter, enter_loop, leave, leave_stub, record};

/// Defines a function that machine code calls, or the type of one. Windows has another convention on x86-64.
macro_rules! machine_fn {
    ($(#[$a:meta])* $v:vis fn $name:ident($($arg:ident: $t:ty),* $(,)?) -> $r:ty $body:block) => {
        #[cfg(target_arch = "x86_64")]
        $(#[$a])*
        $v extern "sysv64" fn $name($($arg: $t),*) -> $r $body
        #[cfg(not(target_arch = "x86_64"))]
        $(#[$a])*
        $v extern "C" fn $name($($arg: $t),*) -> $r $body
    };
}
pub(crate) use machine_fn;

/// Registers for integers, without the two that the environment and the method take.
const INTEGERS: usize = if cfg!(target_arch = "x86_64") { 4 } else { 6 };
const FLOATS: usize = 8;

/// The registers of the arguments. The assembly code knows the layout.
#[repr(C)]
pub(crate) struct Registers {
    integers: [u64; INTEGERS],
    floats: [u64; FLOATS],
}

/// A result in the registers of both kinds.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Raw {
    pub integer: u64,
    pub float: f64,
}

/// Hands out registers and places on the stack in the order of the arguments.
#[derive(Default)]
struct Places {
    integers: usize,
    floats: usize,
    stack: usize,
}

enum Place {
    Integer(usize),
    Float(usize),
    Stack(usize),
}

impl Places {
    fn next(&mut self, letter: u8) -> Place {
        let is_float = matches!(letter, b'F' | b'D');
        let (used, count) =
            if is_float { (&mut self.floats, FLOATS) } else { (&mut self.integers, INTEGERS) };
        *used += 1;
        if *used <= count {
            return if is_float { Place::Float(*used - 1) } else { Place::Integer(*used - 1) };
        }
        self.stack += 1;
        Place::Stack(self.stack - 1)
    }
}

/// The letters of the arguments, the object included.
fn letters(method: &Method) -> impl Iterator<Item = u8> + '_ {
    (!method.is_static()).then_some(b'L').into_iter().chain(method.shorty()[1..].iter().copied())
}

/// A value of one word for a register. riscv64 wants integers with their sign. In its registers for floating point numbers, a
/// `float` has ones above it, and everything else counts as no number.
fn extend(letter: u8, word: u32) -> u64 {
    if letter == b'F' { u64::from(u32::MAX) << 32 | u64::from(word) } else { word as i32 as i64 as u64 }
}

/// Runs `$f::<N>` with the smallest `N` that is enough for `$count` words. Its arrays are on the stack, where the collector
/// looks for references. So they are not larger than necessary, and always filled.
macro_rules! sized {
    ($count:expr, $f:ident($($arg:expr),*)) => {
        match $count {
            0..=6 => $f::<6>($($arg),*),
            7..=24 => $f::<24>($($arg),*),
            _ => $f::<256>($($arg),*),
        }
    };
}

/// Calls the machine code of a method with the arguments in memory.
///
/// # Safety
/// `code` is the code of the method, and `words` has the words that it takes.
pub(crate) unsafe fn call(env: &Env, method: &Method, words: *const u32, code: *const u8) -> u64 {
    // SAFETY: passed on to the caller. A method has as many arguments as words at most.
    let raw = unsafe { sized!(method.ins, call_with(env, method, words, code)) };
    match method.shorty()[0] {
        b'F' => u64::from(raw.float.to_bits() as u32),
        b'D' => raw.float.to_bits(),
        b'J' => raw.integer,
        _ => u64::from(raw.integer as u32),
    }
}

/// # Safety
/// As for [`call`], and the method has at most `N` arguments.
#[inline(never)]
unsafe fn call_with<const N: usize>(env: &Env, method: &Method, words: *const u32, code: *const u8) -> Raw {
    let mut registers = Registers { integers: [0; INTEGERS], floats: [0; FLOATS] };
    let mut stack = [0u64; N];
    let mut places = Places::default();
    let mut at = words;
    for letter in letters(method) {
        // SAFETY: the caller says that the words are there.
        let value = unsafe {
            if matches!(letter, b'J' | b'D') {
                at = at.add(2);
                at.sub(2).cast::<u64>().read_unaligned()
            } else {
                at = at.add(1);
                extend(letter, at.sub(1).read())
            }
        };
        match places.next(letter) {
            Place::Integer(n) => registers.integers[n] = value,
            Place::Float(n) => registers.floats[n] = value,
            Place::Stack(n) => stack[n] = value,
        }
    }
    // SAFETY: the registers and the first `places.stack` entries of the stack have the arguments of the method.
    unsafe { enter(env, method, &registers, stack.as_ptr(), places.stack, code) }
}

machine_fn! {
    /// Changes where the function with a frame pointer returns to, because an exception is pending. A bridge calls it, and
    /// machine code that has no handler.
    pub(crate) fn land(env: &Env, frame: *mut [usize; 2]) -> () {
        // SAFETY: both return at once.
        unsafe { env.return_to_landing(frame) }
    }
}

machine_fn! {
    /// Runs a method that has no machine code, for [`leave`]. `stack` has the arguments for which no register was left.
    fn run(env: &Env, method: *const Method, registers: &Registers, stack: *const u64) -> u64 {
        // SAFETY: machine code passes methods of the runtime, and has put as many arguments there as the method needs.
        unsafe {
            let method = env.keep_method(&*method);
            sized!(method.ins, run_with(env, method, registers, stack))
        }
    }
}

/// # Safety
/// `registers` and `stack` have the arguments of the method, which takes at most `N` words.
#[inline(never)]
unsafe fn run_with<const N: usize>(
    env: &Env,
    method: &'static Method,
    registers: &Registers,
    stack: *const u64,
) -> u64 {
    let mut words = [0u32; N];
    let mut places = Places::default();
    let mut count = 0;
    for letter in letters(method) {
        let value = match places.next(letter) {
            Place::Integer(n) => registers.integers[n],
            Place::Float(n) => registers.floats[n],
            // SAFETY: the caller says so.
            Place::Stack(n) => unsafe { stack.add(n).read() },
        };
        words[count] = value as u32;
        count += 1;
        if matches!(letter, b'J' | b'D') {
            words[count] = (value >> 32) as u32;
            count += 1;
        }
    }
    // The way from machine code to the interpreter is long, so these calls count more than others.
    env.fuel.set(env.fuel.get().saturating_sub(16));
    // The exception stays pending, and machine code looks there.
    let raw = env.invoke_raw(method, &words[..count]).unwrap_or(0);
    if method.shorty()[0] == b'F' { extend(b'F', raw as u32) } else { raw }
}

#[cfg(all(test, any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
mod tests {
    use super::*;

    machine_fn! {
        /// More integers than any processor passes in registers, and all registers for floating point numbers.
        #[allow(clippy::too_many_arguments)]
        fn mix(
            env: usize, method: usize, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64,
            h: f64, i: f64, j: f64, k: f64, l: f64, m: f64, n: f64, o: f64,
        ) -> f64 {
            assert_eq!((env, method), (0x1234, 0x5678));
            assert_eq!([a, b, c, d, e, f, g], [10, 11, 12, 13, 14, 15, u64::MAX]);
            assert_eq!([h, i, j, k, l, m, n, o], [0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 6.5, -7.5]);
            -0.125
        }
    }

    machine_fn! {
        fn add(env: usize, method: usize, a: f32, b: f64, c: f32) -> f64 {
            assert_eq!((env, method), (0x1234, 0x5678));
            f64::from(a) + b + f64::from(c)
        }
    }

    #[test]
    fn numbers_of_one_word_reach_machine_code() {
        let mut registers = Registers { integers: [0; INTEGERS], floats: [0; FLOATS] };
        registers.floats[0] = extend(b'F', 1.5f32.to_bits());
        registers.floats[1] = 0.25f64.to_bits();
        registers.floats[2] = extend(b'F', (-8.0f32).to_bits());
        // SAFETY: the bridge only passes the first two on, so numbers can stand for them. The others fit the function.
        let raw = unsafe {
            let enter = std::mem::transmute::<*const (), Enter>(enter as *const ());
            enter(0x1234, 0x5678, &registers, std::ptr::null(), 0, add as *const u8)
        };
        assert_eq!(raw.float, -6.25);
        assert_eq!(extend(b'I', -5i32 as u32), -5i64 as u64);
    }

    #[test]
    fn arguments_reach_machine_code() {
        let mut registers = Registers { integers: [0; INTEGERS], floats: [0; FLOATS] };
        let (mut stack, mut places) = ([0; 8], Places::default());
        let integers = [10, 11, 12, 13, 14, 15, u64::MAX].map(|v| (b'J', v));
        let floats = [0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 6.5, -7.5].map(|v: f64| (b'D', v.to_bits()));
        for (letter, value) in integers.into_iter().chain(floats) {
            match places.next(letter) {
                Place::Integer(n) => registers.integers[n] = value,
                Place::Float(n) => registers.floats[n] = value,
                Place::Stack(n) => stack[n] = value,
            }
        }
        assert_eq!(places.stack, 7 - INTEGERS);
        // SAFETY: the bridge only passes the first two on, so numbers can stand for them. The others fit the function.
        let raw = unsafe {
            let enter = std::mem::transmute::<*const (), Enter>(enter as *const ());
            enter(0x1234, 0x5678, &registers, stack.as_ptr(), places.stack, mix as *const u8)
        };
        assert_eq!(raw.float, -0.125);
    }

    #[cfg(target_arch = "x86_64")]
    type Enter = extern "sysv64" fn(usize, usize, &Registers, *const u64, usize, *const u8) -> Raw;
    #[cfg(not(target_arch = "x86_64"))]
    type Enter = extern "C" fn(usize, usize, &Registers, *const u64, usize, *const u8) -> Raw;
}
